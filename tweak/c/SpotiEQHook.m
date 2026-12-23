#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#import <AudioToolbox/AudioToolbox.h>
#import <AVFoundation/AVFoundation.h>
#import <objc/runtime.h>
#import <os/lock.h>

#import "fishhook.h"
#import "SpotiEQHook.h"

// Hook source codes reported to UI diagnostics
enum {
    SPOTIEQ_HOOK_REMOTEIO_CALLBACK = 1,
    SPOTIEQ_HOOK_AUGRAPH_OR_CONN   = 2,
    SPOTIEQ_HOOK_REMOTEIO_NOTIFY   = 3,
    SPOTIEQ_HOOK_AUDIOQUEUE        = 4,
    SPOTIEQ_HOOK_AVAUDIOENGINE     = 5,
};

#define MAX_TRACKED_UNITS 64
#define MAX_TRACKED_QUEUES 32

typedef struct {
    AudioUnit unit;
    AudioStreamBasicDescription format;
    bool hasFormat;
    bool callbackWrapped;
    AudioUnit upstreamUnit; // Connected source whose output is processed instead of this unit's
    bool notifyAttached;    // Cleared to switch an attached render notify off
    UInt32 notifyBus;
    uint32_t notifyHookCode;
    AURenderCallback origProc;
    void *origRefCon;
} TrackedUnit;

typedef struct {
    AudioQueueRef queue;
    AudioStreamBasicDescription format;
    bool hasFormat;
} TrackedQueue;

static os_unfair_lock g_registryLock = OS_UNFAIR_LOCK_INIT;
static TrackedUnit g_units[MAX_TRACKED_UNITS];
static TrackedQueue g_queues[MAX_TRACKED_QUEUES];

// Original function pointers — pre-initialized to direct symbols inside SpotiEQ.dylib
// (SpotiEQ.dylib is excluded from fishhook rebinding, so these never recurse).
static OSStatus (*orig_AudioUnitSetProperty)(
    AudioUnit inUnit,
    AudioUnitPropertyID inID,
    AudioUnitScope inScope,
    AudioUnitElement inElement,
    const void *inData,
    UInt32 inDataSize
) = AudioUnitSetProperty;

static OSStatus (*orig_AudioOutputUnitStart)(AudioUnit ci) = AudioOutputUnitStart;

static OSStatus (*orig_AudioComponentInstanceDispose)(AudioComponentInstance inInstance) = AudioComponentInstanceDispose;

static OSStatus (*orig_AUGraphSetNodeInputCallback)(
    AUGraph inGraph,
    AUNode inDestNode,
    UInt32 inDestInputNumber,
    const AURenderCallbackStruct *inInputCallback
) = AUGraphSetNodeInputCallback;

static OSStatus (*orig_AUGraphConnectNodeInput)(
    AUGraph inGraph,
    AUNode inSourceNode,
    UInt32 inSourceOutputNumber,
    AUNode inDestNode,
    UInt32 inDestInputNumber
) = AUGraphConnectNodeInput;

static OSStatus (*orig_AUGraphStart)(AUGraph inGraph) = AUGraphStart;

static OSStatus (*orig_AudioQueueNewOutput)(
    const AudioStreamBasicDescription *inFormat,
    AudioQueueOutputCallback inCallbackProc,
    void *inUserData,
    CFRunLoopRef inCallbackRunLoop,
    CFStringRef inCallbackRunLoopMode,
    UInt32 inFlags,
    AudioQueueRef *outAQ
) = AudioQueueNewOutput;

static OSStatus (*orig_AudioQueueEnqueueBuffer)(
    AudioQueueRef inAQ,
    AudioQueueBufferRef inBuffer,
    UInt32 inNumPacketDescs,
    const AudioStreamPacketDescription *inPacketDescs
) = AudioQueueEnqueueBuffer;

static OSStatus (*orig_AudioQueueEnqueueBufferWithParameters)(
    AudioQueueRef inAQ,
    AudioQueueBufferRef inBuffer,
    UInt32 inNumPacketDescs,
    const AudioStreamPacketDescription *inPacketDescs,
    UInt32 inTrimFramesAtStart,
    UInt32 inTrimFramesAtEnd,
    UInt32 inNumParamValues,
    const AudioQueueParameterEvent *inParamValues,
    const AudioTimeStamp *inStartTime,
    AudioTimeStamp *outActualStartTime
) = AudioQueueEnqueueBufferWithParameters;

static OSStatus (*orig_AudioQueueDispose)(AudioQueueRef inAQ, Boolean inImmediate) = AudioQueueDispose;

// MARK: - Unit & Queue Registry Helpers

static TrackedUnit *find_or_alloc_unit_locked(AudioUnit unit, bool create) {
    if (!unit) return NULL;
    TrackedUnit *freeSlot = NULL;
    for (int i = 0; i < MAX_TRACKED_UNITS; i++) {
        if (g_units[i].unit == unit) {
            return &g_units[i];
        }
        if (g_units[i].unit == NULL && freeSlot == NULL) {
            freeSlot = &g_units[i];
        }
    }
    if (create && freeSlot != NULL) {
        memset(freeSlot, 0, sizeof(*freeSlot));
        freeSlot->unit = unit;
        return freeSlot;
    }
    return NULL;
}

static void remove_unit_locked(AudioUnit unit) {
    if (!unit) return;
    for (int i = 0; i < MAX_TRACKED_UNITS; i++) {
        if (g_units[i].unit == unit) {
            memset(&g_units[i], 0, sizeof(g_units[i]));
        } else if (g_units[i].upstreamUnit == unit) {
            g_units[i].upstreamUnit = NULL;
        }
    }
}

static TrackedQueue *find_or_alloc_queue_locked(AudioQueueRef queue, bool create) {
    if (!queue) return NULL;
    TrackedQueue *freeSlot = NULL;
    for (int i = 0; i < MAX_TRACKED_QUEUES; i++) {
        if (g_queues[i].queue == queue) {
            return &g_queues[i];
        }
        if (g_queues[i].queue == NULL && freeSlot == NULL) {
            freeSlot = &g_queues[i];
        }
    }
    if (create && freeSlot != NULL) {
        memset(freeSlot, 0, sizeof(*freeSlot));
        freeSlot->queue = queue;
        return freeSlot;
    }
    return NULL;
}

static void remove_queue_locked(AudioQueueRef queue) {
    if (!queue) return;
    for (int i = 0; i < MAX_TRACKED_QUEUES; i++) {
        if (g_queues[i].queue == queue) {
            memset(&g_queues[i], 0, sizeof(g_queues[i]));
            return;
        }
    }
}

static bool is_output_audio_unit(AudioUnit unit) {
    if (!unit) return false;
    AudioComponent comp = AudioComponentInstanceGetComponent(unit);
    if (!comp) return false;
    AudioComponentDescription desc;
    memset(&desc, 0, sizeof(desc));
    if (AudioComponentGetDescription(comp, &desc) != noErr) {
        return false;
    }
    return desc.componentType == kAudioUnitType_Output;
}

static bool query_unit_format(AudioUnit unit, AudioUnitScope scope, AudioUnitElement bus, AudioStreamBasicDescription *outDesc) {
    if (!unit || !outDesc) return false;
    AudioStreamBasicDescription desc;
    memset(&desc, 0, sizeof(desc));
    UInt32 size = sizeof(desc);
    if (AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, scope, bus, &desc, &size) == noErr &&
        desc.mSampleRate > 0 && desc.mChannelsPerFrame > 0) {
        *outDesc = desc;
        return true;
    }
    return false;
}

// Reads the format of the audio that passes through our hook on this unit. Must be called without
// g_registryLock: CoreAudio takes its own locks here, and the render thread holds those when it
// asks for ours.
static void refresh_unit_format(AudioUnit unit) {
    if (!unit) return;
    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *slot = find_or_alloc_unit_locked(unit, false);
    bool tracked = slot != NULL;
    UInt32 bus = slot ? slot->notifyBus : 0;
    os_unfair_lock_unlock(&g_registryLock);
    if (!tracked) return;

    bool isOutput = is_output_audio_unit(unit);
    AudioUnitScope scope = isOutput ? kAudioUnitScope_Input : kAudioUnitScope_Output;
    AudioUnitScope fallbackScope = isOutput ? kAudioUnitScope_Output : kAudioUnitScope_Input;
    AudioStreamBasicDescription desc;
    if (!query_unit_format(unit, scope, bus, &desc) &&
        !query_unit_format(unit, fallbackScope, bus, &desc)) {
        return;
    }

    os_unfair_lock_lock(&g_registryLock);
    slot = find_or_alloc_unit_locked(unit, false);
    if (slot) {
        slot->format = desc;
        slot->hasFormat = true;
    }
    os_unfair_lock_unlock(&g_registryLock);
}

// Formats also change from inside the frameworks (new output device, AUGraph initialization),
// where our symbol hooks do not reach.
static void spotieq_format_changed(
    void *inRefCon,
    AudioUnit inUnit,
    AudioUnitPropertyID inID,
    AudioUnitScope inScope,
    AudioUnitElement inElement
) {
    (void)inRefCon; (void)inID; (void)inScope; (void)inElement;
    refresh_unit_format(inUnit);
}

static void watch_unit_format(AudioUnit unit) {
    // Remove first: the unit may be watched already.
    AudioUnitRemovePropertyListenerWithUserData(
        unit, kAudioUnitProperty_StreamFormat, spotieq_format_changed, NULL);
    AudioUnitAddPropertyListener(
        unit, kAudioUnitProperty_StreamFormat, spotieq_format_changed, NULL);
    refresh_unit_format(unit);
}

// MARK: - Core PCM Dispatch (Real-Time Thread Safe, Zero Allocations)

static void process_audio_buffer_list(
    AudioBufferList *ioData,
    UInt32 frameCount,
    const AudioStreamBasicDescription *asbd,
    bool hasAsbd,
    uintptr_t stream,
    uint32_t hookCode
) {
    if (!ioData || frameCount == 0 || ioData->mNumberBuffers == 0) {
        return;
    }

    double sr = (hasAsbd && asbd->mSampleRate >= 8000.0) ? asbd->mSampleRate : 44100.0;

    if (hasAsbd && asbd->mFormatID == kAudioFormatLinearPCM) {
        const bool isFloat = (asbd->mFormatFlags & kAudioFormatFlagIsFloat) != 0;
        const bool isSignedInt = (asbd->mFormatFlags & kAudioFormatFlagIsSignedInteger) != 0;
        const UInt32 bits = asbd->mBitsPerChannel;

        if (isFloat && bits == 32) {
            if (ioData->mNumberBuffers >= 2 &&
                ioData->mBuffers[0].mNumberChannels == 1 &&
                ioData->mBuffers[1].mNumberChannels == 1 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[1].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * sizeof(float) &&
                ioData->mBuffers[1].mDataByteSize >= frameCount * sizeof(float)) {
                spotieq_process_f32_planar(
                    (float *)ioData->mBuffers[0].mData,
                    (float *)ioData->mBuffers[1].mData,
                    frameCount,
                    sr,
                    stream,
                    hookCode
                );
                return;
            }
            if (ioData->mNumberBuffers >= 1 &&
                ioData->mBuffers[0].mNumberChannels == 2 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * 2 * sizeof(float)) {
                spotieq_process_f32_interleaved(
                    (float *)ioData->mBuffers[0].mData,
                    frameCount,
                    sr,
                    stream,
                    hookCode
                );
                return;
            }
        } else if (isSignedInt && bits == 16) {
            if (ioData->mNumberBuffers >= 2 &&
                ioData->mBuffers[0].mNumberChannels == 1 &&
                ioData->mBuffers[1].mNumberChannels == 1 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[1].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * sizeof(int16_t) &&
                ioData->mBuffers[1].mDataByteSize >= frameCount * sizeof(int16_t)) {
                spotieq_process_i16_planar(
                    (int16_t *)ioData->mBuffers[0].mData,
                    (int16_t *)ioData->mBuffers[1].mData,
                    frameCount,
                    sr,
                    stream,
                    hookCode
                );
                return;
            }
            if (ioData->mNumberBuffers >= 1 &&
                ioData->mBuffers[0].mNumberChannels == 2 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * 2 * sizeof(int16_t)) {
                spotieq_process_i16_interleaved(
                    (int16_t *)ioData->mBuffers[0].mData,
                    frameCount,
                    sr,
                    stream,
                    hookCode
                );
                return;
            }
        } else if (isSignedInt && bits == 32) {
            uint32_t fracBits = (asbd->mFormatFlags & kLinearPCMFormatFlagsSampleFractionMask)
                >> kLinearPCMFormatFlagsSampleFractionShift;
            if (ioData->mNumberBuffers >= 2 &&
                ioData->mBuffers[0].mNumberChannels == 1 &&
                ioData->mBuffers[1].mNumberChannels == 1 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[1].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * sizeof(int32_t) &&
                ioData->mBuffers[1].mDataByteSize >= frameCount * sizeof(int32_t)) {
                spotieq_process_i32_planar(
                    (int32_t *)ioData->mBuffers[0].mData,
                    (int32_t *)ioData->mBuffers[1].mData,
                    frameCount,
                    sr,
                    fracBits,
                    stream,
                    hookCode
                );
                return;
            }
            if (ioData->mNumberBuffers >= 1 &&
                ioData->mBuffers[0].mNumberChannels == 2 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * 2 * sizeof(int32_t)) {
                spotieq_process_i32_interleaved(
                    (int32_t *)ioData->mBuffers[0].mData,
                    frameCount,
                    sr,
                    fracBits,
                    stream,
                    hookCode
                );
                return;
            }
        } else if (isSignedInt && bits == 24) {
            const bool planar = ioData->mNumberBuffers >= 2 &&
                ioData->mBuffers[0].mNumberChannels == 1 &&
                ioData->mBuffers[1].mNumberChannels == 1;
            const bool interleaved = !planar && ioData->mBuffers[0].mNumberChannels == 2;
            // For non-interleaved streams mBytesPerFrame covers a single channel.
            const size_t stride = asbd->mBytesPerFrame;
            const size_t container = interleaved ? stride / 2 : stride;
            if ((planar || interleaved) &&
                (container == 3 || container == 4) &&
                (asbd->mFormatFlags & kAudioFormatFlagIsBigEndian) == 0 &&
                ioData->mBuffers[0].mData != NULL &&
                ioData->mBuffers[0].mDataByteSize >= frameCount * stride &&
                (interleaved ||
                 (ioData->mBuffers[1].mData != NULL &&
                  ioData->mBuffers[1].mDataByteSize >= frameCount * stride))) {
                const bool alignedHigh = container == 4 &&
                    (asbd->mFormatFlags & kAudioFormatFlagIsAlignedHigh) != 0;
                uint8_t *left = (uint8_t *)ioData->mBuffers[0].mData + (alignedHigh ? 1 : 0);
                uint8_t *right = interleaved
                    ? left + container
                    : (uint8_t *)ioData->mBuffers[1].mData + (alignedHigh ? 1 : 0);
                spotieq_process_i24(
                    left,
                    right,
                    stride,
                    container == 4 && !alignedHigh,
                    frameCount,
                    sr,
                    stream,
                    hookCode
                );
            }
        }
        // The format is known: leave what we cannot handle alone instead of guessing below.
        return;
    }

    // Fallback format inference if ASBD wasn't available:
    // iOS CoreAudio canonical AudioUnit format is Float32 planar (4 bytes/frame per channel).
    if (ioData->mNumberBuffers >= 2 &&
        ioData->mBuffers[0].mNumberChannels == 1 &&
        ioData->mBuffers[1].mNumberChannels == 1 &&
        ioData->mBuffers[0].mData != NULL &&
        ioData->mBuffers[1].mData != NULL) {
        UInt32 bpf = ioData->mBuffers[0].mDataByteSize / frameCount;
        if (bpf == sizeof(float)) {
            spotieq_process_f32_planar(
                (float *)ioData->mBuffers[0].mData,
                (float *)ioData->mBuffers[1].mData,
                frameCount,
                sr,
                stream,
                hookCode
            );
        } else if (bpf == sizeof(int16_t)) {
            spotieq_process_i16_planar(
                (int16_t *)ioData->mBuffers[0].mData,
                (int16_t *)ioData->mBuffers[1].mData,
                frameCount,
                sr,
                stream,
                hookCode
            );
        }
    } else if (ioData->mNumberBuffers >= 1 &&
               ioData->mBuffers[0].mNumberChannels == 2 &&
               ioData->mBuffers[0].mData != NULL) {
        UInt32 bpf = ioData->mBuffers[0].mDataByteSize / frameCount;
        if (bpf == 2 * sizeof(float)) {
            spotieq_process_f32_interleaved(
                (float *)ioData->mBuffers[0].mData,
                frameCount,
                sr,
                stream,
                hookCode
            );
        } else if (bpf == 2 * sizeof(int16_t)) {
            spotieq_process_i16_interleaved(
                (int16_t *)ioData->mBuffers[0].mData,
                frameCount,
                sr,
                stream,
                hookCode
            );
        }
    }
}

// MARK: - Render Callback Wrapper & PostRender Notify

static OSStatus spotieq_wrapped_render_callback(
    void *inRefCon,
    AudioUnitRenderActionFlags *ioActionFlags,
    const AudioTimeStamp *inTimeStamp,
    UInt32 inBusNumber,
    UInt32 inNumberFrames,
    AudioBufferList *ioData
) {
    AudioUnit unit = (AudioUnit)inRefCon;
    AURenderCallback origProc = NULL;
    void *origRefCon = NULL;
    AudioStreamBasicDescription asbd;
    memset(&asbd, 0, sizeof(asbd));
    bool hasFormat = false;

    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *slot = find_or_alloc_unit_locked(unit, false);
    if (slot) {
        origProc = slot->origProc;
        origRefCon = slot->origRefCon;
        hasFormat = slot->hasFormat;
        asbd = slot->format;
    }
    os_unfair_lock_unlock(&g_registryLock);

    if (!origProc) {
        return noErr;
    }

    OSStatus status = origProc(origRefCon, ioActionFlags, inTimeStamp, inBusNumber, inNumberFrames, ioData);
    if (status == noErr && ioData != NULL) {
        if (ioActionFlags == NULL || (*ioActionFlags & kAudioUnitRenderAction_OutputIsSilence) == 0) {
            process_audio_buffer_list(ioData, inNumberFrames, &asbd, hasFormat, (uintptr_t)unit, SPOTIEQ_HOOK_REMOTEIO_CALLBACK);
        }
    }
    return status;
}

static OSStatus spotieq_post_render_notify(
    void *inRefCon,
    AudioUnitRenderActionFlags *ioActionFlags,
    const AudioTimeStamp *inTimeStamp,
    UInt32 inBusNumber,
    UInt32 inNumberFrames,
    AudioBufferList *ioData
) {
    (void)inTimeStamp;
    if (!ioActionFlags || !ioData) return noErr;
    if ((*ioActionFlags & kAudioUnitRenderAction_PostRender) == 0) return noErr;
    if ((*ioActionFlags & kAudioUnitRenderAction_PostRenderError) != 0) return noErr;
    if ((*ioActionFlags & kAudioUnitRenderAction_OutputIsSilence) != 0) return noErr;

    AudioUnit unit = (AudioUnit)inRefCon;
    AudioStreamBasicDescription asbd;
    memset(&asbd, 0, sizeof(asbd));
    bool hasFormat = false;
    uint32_t hookCode = SPOTIEQ_HOOK_REMOTEIO_NOTIFY;

    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *slot = find_or_alloc_unit_locked(unit, false);
    bool active = slot && slot->notifyAttached && slot->notifyBus == inBusNumber;
    if (active) {
        hookCode = slot->notifyHookCode;
        hasFormat = slot->hasFormat;
        asbd = slot->format;
    }
    os_unfair_lock_unlock(&g_registryLock);
    if (!active) return noErr;

    process_audio_buffer_list(ioData, inNumberFrames, &asbd, hasFormat, (uintptr_t)unit, hookCode);
    return noErr;
}

static void attach_post_render_notify_to_unit(AudioUnit unit, UInt32 bus, uint32_t hookCode) {
    if (!unit) return;

    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *slot = find_or_alloc_unit_locked(unit, true);
    if (slot) {
        slot->notifyAttached = true;
        slot->notifyBus = bus;
        slot->notifyHookCode = hookCode;
    }
    os_unfair_lock_unlock(&g_registryLock);
    if (!slot) return;

    watch_unit_format(unit);

    // Always register again instead of trusting the slot: units disposed inside the frameworks
    // are not seen by our hooks, and a new unit can get the same address.
    AudioUnitRemoveRenderNotify(unit, spotieq_post_render_notify, unit);
    if (AudioUnitAddRenderNotify(unit, spotieq_post_render_notify, unit) != noErr) {
        os_unfair_lock_lock(&g_registryLock);
        slot = find_or_alloc_unit_locked(unit, false);
        if (slot) slot->notifyAttached = false;
        os_unfair_lock_unlock(&g_registryLock);
    }
}

// Stops processing at the source that used to feed an output unit. Only our own records are
// touched, because the source may already have been disposed.
static void forget_upstream_locked(TrackedUnit *outSlot) {
    if (outSlot->upstreamUnit) {
        TrackedUnit *source = find_or_alloc_unit_locked(outSlot->upstreamUnit, false);
        if (source) source->notifyAttached = false;
        outSlot->upstreamUnit = NULL;
    }
}

// Processes the output of the unit connected to an output unit. Exactly one point per output
// unit stays active, otherwise the EQ would be applied twice.
static void hook_upstream_unit(AudioUnit outUnit, AudioUnit sourceUnit, UInt32 sourceBus, uint32_t hookCode) {
    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *outSlot = find_or_alloc_unit_locked(outUnit, true);
    if (outSlot) {
        forget_upstream_locked(outSlot);
        outSlot->upstreamUnit = sourceUnit;
        outSlot->notifyAttached = false;
        outSlot->callbackWrapped = false;
    }
    os_unfair_lock_unlock(&g_registryLock);
    if (outSlot) {
        attach_post_render_notify_to_unit(sourceUnit, sourceBus, hookCode);
    }
}

// Remembers the app's render callback; returns false if the unit cannot be tracked.
static bool record_wrapped_callback(AudioUnit unit, const AURenderCallbackStruct *callback) {
    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *slot = find_or_alloc_unit_locked(unit, true);
    if (slot) {
        forget_upstream_locked(slot);
        slot->notifyAttached = false;
        slot->origProc = callback->inputProc;
        slot->origRefCon = callback->inputProcRefCon;
        slot->callbackWrapped = true;
    }
    os_unfair_lock_unlock(&g_registryLock);
    if (!slot) return false;
    watch_unit_format(unit);
    return true;
}

// Refreshes the format before an output unit starts and hooks the unit itself if nothing else does.
static void prepare_output_unit(AudioUnit unit, uint32_t hookCode) {
    os_unfair_lock_lock(&g_registryLock);
    TrackedUnit *slot = find_or_alloc_unit_locked(unit, true);
    bool needsNotify = slot && !slot->callbackWrapped && !slot->upstreamUnit;
    os_unfair_lock_unlock(&g_registryLock);
    if (needsNotify) {
        attach_post_render_notify_to_unit(unit, 0, hookCode);
    } else {
        refresh_unit_format(unit);
    }
}

// MARK: - Hooked CoreAudio C Functions

static OSStatus hook_AudioUnitSetProperty(
    AudioUnit inUnit,
    AudioUnitPropertyID inID,
    AudioUnitScope inScope,
    AudioUnitElement inElement,
    const void *inData,
    UInt32 inDataSize
) {
    if (inID == kAudioUnitProperty_SetRenderCallback &&
        inScope == kAudioUnitScope_Input &&
        inElement == 0 &&
        inData != NULL &&
        inDataSize >= sizeof(AURenderCallbackStruct) &&
        is_output_audio_unit(inUnit)) {
        const AURenderCallbackStruct *cb = (const AURenderCallbackStruct *)inData;
        if (cb->inputProc != NULL && cb->inputProc != spotieq_wrapped_render_callback) {
            if (record_wrapped_callback(inUnit, cb)) {
                AURenderCallbackStruct wrapped;
                wrapped.inputProc = spotieq_wrapped_render_callback;
                wrapped.inputProcRefCon = inUnit;
                return orig_AudioUnitSetProperty(inUnit, inID, inScope, inElement, &wrapped, sizeof(wrapped));
            }
        } else if (cb->inputProc == NULL) {
            os_unfair_lock_lock(&g_registryLock);
            TrackedUnit *slot = find_or_alloc_unit_locked(inUnit, false);
            if (slot) {
                slot->origProc = NULL;
                slot->origRefCon = NULL;
                slot->callbackWrapped = false;
            }
            os_unfair_lock_unlock(&g_registryLock);
        }
    } else if (inID == kAudioUnitProperty_MakeConnection &&
               inScope == kAudioUnitScope_Input &&
               inElement == 0 &&
               inData != NULL &&
               inDataSize >= sizeof(AudioUnitConnection) &&
               is_output_audio_unit(inUnit)) {
        const AudioUnitConnection *conn = (const AudioUnitConnection *)inData;
        if (conn->sourceAudioUnit != NULL) {
            hook_upstream_unit(
                inUnit,
                conn->sourceAudioUnit,
                conn->sourceOutputNumber,
                SPOTIEQ_HOOK_AUGRAPH_OR_CONN
            );
        }
    }

    OSStatus status = orig_AudioUnitSetProperty(inUnit, inID, inScope, inElement, inData, inDataSize);
    if (status == noErr && inID == kAudioUnitProperty_StreamFormat) {
        refresh_unit_format(inUnit);
    }
    return status;
}

static OSStatus hook_AUGraphSetNodeInputCallback(
    AUGraph inGraph,
    AUNode inDestNode,
    UInt32 inDestInputNumber,
    const AURenderCallbackStruct *inInputCallback
) {
    AudioUnit destUnit = NULL;
    if (inGraph && inDestInputNumber == 0 && inInputCallback && inInputCallback->inputProc &&
        AUGraphNodeInfo(inGraph, inDestNode, NULL, &destUnit) == noErr &&
        is_output_audio_unit(destUnit) &&
        inInputCallback->inputProc != spotieq_wrapped_render_callback &&
        record_wrapped_callback(destUnit, inInputCallback)) {
        AURenderCallbackStruct wrapped;
        wrapped.inputProc = spotieq_wrapped_render_callback;
        wrapped.inputProcRefCon = destUnit;
        return orig_AUGraphSetNodeInputCallback(inGraph, inDestNode, inDestInputNumber, &wrapped);
    }
    return orig_AUGraphSetNodeInputCallback(inGraph, inDestNode, inDestInputNumber, inInputCallback);
}

static OSStatus hook_AUGraphConnectNodeInput(
    AUGraph inGraph,
    AUNode inSourceNode,
    UInt32 inSourceOutputNumber,
    AUNode inDestNode,
    UInt32 inDestInputNumber
) {
    OSStatus status = orig_AUGraphConnectNodeInput(
        inGraph,
        inSourceNode,
        inSourceOutputNumber,
        inDestNode,
        inDestInputNumber
    );
    if (status == noErr && inGraph && inDestInputNumber == 0) {
        AudioUnit srcUnit = NULL;
        AudioUnit destUnit = NULL;
        if (AUGraphNodeInfo(inGraph, inDestNode, NULL, &destUnit) == noErr &&
            is_output_audio_unit(destUnit) &&
            AUGraphNodeInfo(inGraph, inSourceNode, NULL, &srcUnit) == noErr &&
            srcUnit != NULL) {
            hook_upstream_unit(destUnit, srcUnit, inSourceOutputNumber, SPOTIEQ_HOOK_AUGRAPH_OR_CONN);
        }
    }
    return status;
}

static OSStatus hook_AUGraphStart(AUGraph inGraph) {
    if (inGraph) {
        UInt32 nodeCount = 0;
        if (AUGraphGetNodeCount(inGraph, &nodeCount) == noErr) {
            for (UInt32 i = 0; i < nodeCount; i++) {
                AUNode node = 0;
                AudioUnit unit = NULL;
                if (AUGraphGetIndNode(inGraph, i, &node) == noErr &&
                    AUGraphNodeInfo(inGraph, node, NULL, &unit) == noErr &&
                    is_output_audio_unit(unit)) {
                    prepare_output_unit(unit, SPOTIEQ_HOOK_REMOTEIO_NOTIFY);
                }
            }
        }
    }
    return orig_AUGraphStart(inGraph);
}

static OSStatus hook_AudioOutputUnitStart(AudioUnit ci) {
    if (ci && is_output_audio_unit(ci)) {
        prepare_output_unit(ci, SPOTIEQ_HOOK_REMOTEIO_NOTIFY);
    }
    return orig_AudioOutputUnitStart(ci);
}

static OSStatus hook_AudioComponentInstanceDispose(AudioComponentInstance inInstance) {
    if (inInstance) {
        os_unfair_lock_lock(&g_registryLock);
        remove_unit_locked((AudioUnit)inInstance);
        os_unfair_lock_unlock(&g_registryLock);
    }
    return orig_AudioComponentInstanceDispose(inInstance);
}

// MARK: - Hooked AudioQueue C Functions

static void process_audio_queue_buffer(AudioQueueRef inAQ, AudioQueueBufferRef inBuffer) {
    if (!inAQ || !inBuffer || !inBuffer->mAudioData || inBuffer->mAudioDataByteSize == 0) {
        return;
    }
    AudioStreamBasicDescription asbd;
    memset(&asbd, 0, sizeof(asbd));
    bool hasFormat = false;

    os_unfair_lock_lock(&g_registryLock);
    TrackedQueue *slot = find_or_alloc_queue_locked(inAQ, false);
    if (slot && slot->hasFormat) {
        asbd = slot->format;
        hasFormat = true;
    }
    os_unfair_lock_unlock(&g_registryLock);

    if (!hasFormat || asbd.mFormatID != kAudioFormatLinearPCM || asbd.mBytesPerFrame == 0) {
        return;
    }

    UInt32 frames = inBuffer->mAudioDataByteSize / asbd.mBytesPerFrame;
    if (frames == 0) return;

    AudioBufferList abl;
    abl.mNumberBuffers = 1;
    abl.mBuffers[0].mNumberChannels = asbd.mChannelsPerFrame;
    abl.mBuffers[0].mDataByteSize = inBuffer->mAudioDataByteSize;
    abl.mBuffers[0].mData = inBuffer->mAudioData;

    process_audio_buffer_list(&abl, frames, &asbd, true, (uintptr_t)inAQ, SPOTIEQ_HOOK_AUDIOQUEUE);
}

static OSStatus hook_AudioQueueNewOutput(
    const AudioStreamBasicDescription *inFormat,
    AudioQueueOutputCallback inCallbackProc,
    void *inUserData,
    CFRunLoopRef inCallbackRunLoop,
    CFStringRef inCallbackRunLoopMode,
    UInt32 inFlags,
    AudioQueueRef *outAQ
) {
    OSStatus status = orig_AudioQueueNewOutput(
        inFormat,
        inCallbackProc,
        inUserData,
        inCallbackRunLoop,
        inCallbackRunLoopMode,
        inFlags,
        outAQ
    );
    if (status == noErr && outAQ && *outAQ && inFormat) {
        os_unfair_lock_lock(&g_registryLock);
        TrackedQueue *slot = find_or_alloc_queue_locked(*outAQ, true);
        if (slot) {
            slot->format = *inFormat;
            slot->hasFormat = true;
        }
        os_unfair_lock_unlock(&g_registryLock);
    }
    return status;
}

static OSStatus hook_AudioQueueEnqueueBuffer(
    AudioQueueRef inAQ,
    AudioQueueBufferRef inBuffer,
    UInt32 inNumPacketDescs,
    const AudioStreamPacketDescription *inPacketDescs
) {
    process_audio_queue_buffer(inAQ, inBuffer);
    return orig_AudioQueueEnqueueBuffer(inAQ, inBuffer, inNumPacketDescs, inPacketDescs);
}

static OSStatus hook_AudioQueueEnqueueBufferWithParameters(
    AudioQueueRef inAQ,
    AudioQueueBufferRef inBuffer,
    UInt32 inNumPacketDescs,
    const AudioStreamPacketDescription *inPacketDescs,
    UInt32 inTrimFramesAtStart,
    UInt32 inTrimFramesAtEnd,
    UInt32 inNumParamValues,
    const AudioQueueParameterEvent *inParamValues,
    const AudioTimeStamp *inStartTime,
    AudioTimeStamp *outActualStartTime
) {
    process_audio_queue_buffer(inAQ, inBuffer);
    return orig_AudioQueueEnqueueBufferWithParameters(
        inAQ,
        inBuffer,
        inNumPacketDescs,
        inPacketDescs,
        inTrimFramesAtStart,
        inTrimFramesAtEnd,
        inNumParamValues,
        inParamValues,
        inStartTime,
        outActualStartTime
    );
}

static OSStatus hook_AudioQueueDispose(AudioQueueRef inAQ, Boolean inImmediate) {
    if (inAQ) {
        os_unfair_lock_lock(&g_registryLock);
        remove_queue_locked(inAQ);
        os_unfair_lock_unlock(&g_registryLock);
    }
    return orig_AudioQueueDispose(inAQ, inImmediate);
}

// MARK: - AVAudioEngine Swizzle (Catches AVFAudio Pipelines Inside Dyld Shared Cache)

static BOOL (*orig_AVAudioEngine_startAndReturnError)(id self, SEL _cmd, NSError **outError) = NULL;

static BOOL hook_AVAudioEngine_startAndReturnError(AVAudioEngine *self, SEL _cmd, NSError **outError) {
    if (!self.isInManualRenderingMode && !self.isRunning) {
        AudioUnit targetUnit = NULL;
        UInt32 targetBus = 0;

        AVAudioOutputNode *outNode = self.outputNode;
        AVAudioConnectionPoint *conn = [self inputConnectionPointForNode:outNode inputBus:0];
        if (conn && conn.node && [conn.node respondsToSelector:@selector(audioUnit)]) {
            targetUnit = [(AVAudioUnit *)conn.node audioUnit];
            targetBus = (UInt32)conn.bus;
        }

        // Runs on every start: after a route change the engine can come back with another
        // sample rate, another graph or other units.
        AudioUnit outUnit = outNode.audioUnit;
        if (targetUnit && outUnit) {
            hook_upstream_unit(outUnit, targetUnit, targetBus, SPOTIEQ_HOOK_AVAUDIOENGINE);
        } else if (outUnit) {
            prepare_output_unit(outUnit, SPOTIEQ_HOOK_AVAUDIOENGINE);
        }
    }
    return orig_AVAudioEngine_startAndReturnError(self, _cmd, outError);
}

static void install_avaudioengine_swizzle(void) {
    Class cls = NSClassFromString(@"AVAudioEngine");
    if (!cls) return;
    SEL sel = @selector(startAndReturnError:);
    Method method = class_getInstanceMethod(cls, sel);
    if (!method) return;
    orig_AVAudioEngine_startAndReturnError = (BOOL (*)(id, SEL, NSError **))method_getImplementation(method);
    method_setImplementation(method, (IMP)hook_AVAudioEngine_startAndReturnError);
}

// MARK: - Constructor Entrypoint

static void install_coreaudio_hooks(void) {
    struct rebinding rebindings[] = {
        { "AudioUnitSetProperty", (void *)hook_AudioUnitSetProperty, NULL },
        { "AudioOutputUnitStart", (void *)hook_AudioOutputUnitStart, NULL },
        { "AudioComponentInstanceDispose", (void *)hook_AudioComponentInstanceDispose, NULL },
        { "AUGraphSetNodeInputCallback", (void *)hook_AUGraphSetNodeInputCallback, NULL },
        { "AUGraphConnectNodeInput", (void *)hook_AUGraphConnectNodeInput, NULL },
        { "AUGraphStart", (void *)hook_AUGraphStart, NULL },
        { "AudioQueueNewOutput", (void *)hook_AudioQueueNewOutput, NULL },
        { "AudioQueueEnqueueBuffer", (void *)hook_AudioQueueEnqueueBuffer, NULL },
        { "AudioQueueEnqueueBufferWithParameters", (void *)hook_AudioQueueEnqueueBufferWithParameters, NULL },
        { "AudioQueueDispose", (void *)hook_AudioQueueDispose, NULL },
    };
    spotieq_rebind_symbols(rebindings, sizeof(rebindings) / sizeof(rebindings[0]));
    install_avaudioengine_swizzle();
}

__attribute__((constructor))
static void spotieq_tweak_entry(void) {
    @autoreleasepool {
        NSArray<NSString *> *paths = NSSearchPathForDirectoriesInDomains(
            NSApplicationSupportDirectory,
            NSUserDomainMask,
            YES
        );
        NSString *baseDir = paths.firstObject ?: NSTemporaryDirectory();
        NSString *dataDir = [baseDir stringByAppendingPathComponent:@"SpotiEQ"];
        [[NSFileManager defaultManager] createDirectoryAtPath:dataDir
                                  withIntermediateDirectories:YES
                                                   attributes:nil
                                                        error:nil];
        spotieq_init(dataDir.UTF8String);

        install_coreaudio_hooks();

        __block BOOL uiInstalled = NO;
        void (^scheduleUI)(void) = ^{
            if (uiInstalled) return;
            uiInstalled = YES;
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.0 * NSEC_PER_SEC)),
                           dispatch_get_main_queue(), ^{
                spotieq_install_ui();
            });
        };

        [[NSNotificationCenter defaultCenter] addObserverForName:UIApplicationDidBecomeActiveNotification
                                                          object:nil
                                                           queue:[NSOperationQueue mainQueue]
                                                      usingBlock:^(__unused NSNotification *note) {
            scheduleUI();
        }];
    }
}
