// Derived from Facebook fishhook (BSD-3-Clause), hardened for modern iOS arm64/arm64e:
// - Safely unprotects __DATA_CONST via vm_protect (with VM_PROT_COPY fallback).
// - Skips dyld shared cache system libraries (MH_DYLIB_IN_CACHE) and our own dylib image
//   so we never touch PAC-protected system tables or recurse into our own hooks.

#include "fishhook.h"

#include <dlfcn.h>
#include <mach/mach.h>
#include <mach/vm_map.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <mach-o/nlist.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/types.h>

#ifndef MH_DYLIB_IN_CACHE
#define MH_DYLIB_IN_CACHE 0x80000000
#endif

#ifdef __LP64__
typedef struct mach_header_64 mach_header_t;
typedef struct segment_command_64 segment_command_t;
typedef struct section_64 section_t;
typedef struct nlist_64 nlist_t;
#define LC_SEGMENT_ARCH_DEPENDENT LC_SEGMENT_64
#else
typedef struct mach_header mach_header_t;
typedef struct segment_command segment_command_t;
typedef struct section section_t;
typedef struct nlist nlist_t;
#define LC_SEGMENT_ARCH_DEPENDENT LC_SEGMENT
#endif

#ifndef SEG_DATA_CONST
#define SEG_DATA_CONST "__DATA_CONST"
#endif

struct rebindings_entry {
    struct rebinding *rebindings;
    size_t rebindings_nel;
    struct rebindings_entry *next;
};

static struct rebindings_entry *_rebindings_head = NULL;
static const void *_self_image_base = NULL;

static void init_self_image_base(void) {
    if (_self_image_base != NULL) {
        return;
    }
    Dl_info info;
    if (dladdr((const void *)&spotieq_rebind_symbols, &info) != 0) {
        _self_image_base = info.dli_fbase;
    }
}

static int prepend_rebindings(
    struct rebindings_entry **rebindings_head,
    struct rebinding rebindings[],
    size_t nel
) {
    struct rebindings_entry *new_entry = (struct rebindings_entry *)malloc(sizeof(struct rebindings_entry));
    if (!new_entry) {
        return -1;
    }
    new_entry->rebindings = (struct rebinding *)malloc(sizeof(struct rebinding) * nel);
    if (!new_entry->rebindings) {
        free(new_entry);
        return -1;
    }
    memcpy(new_entry->rebindings, rebindings, sizeof(struct rebinding) * nel);
    new_entry->rebindings_nel = nel;
    new_entry->next = *rebindings_head;
    *rebindings_head = new_entry;
    return 0;
}

static int ensure_writable(void *addr, size_t size, int *did_change_prot) {
    *did_change_prot = 0;
    vm_address_t page_start = (vm_address_t)addr & ~(vm_address_t)(vm_page_size - 1);
    vm_address_t page_end = ((vm_address_t)addr + size + vm_page_size - 1) & ~(vm_address_t)(vm_page_size - 1);
    vm_size_t prot_size = page_end - page_start;
    if (prot_size == 0) {
        return 0;
    }

    kern_return_t kr = vm_protect(
        mach_task_self(),
        page_start,
        prot_size,
        FALSE,
        VM_PROT_READ | VM_PROT_WRITE
    );
    if (kr != KERN_SUCCESS) {
        kr = vm_protect(
            mach_task_self(),
            page_start,
            prot_size,
            FALSE,
            VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY
        );
    }
    if (kr == KERN_SUCCESS) {
        *did_change_prot = 1;
        return 0;
    }
    return -1;
}

static void perform_rebinding_with_section(
    struct rebindings_entry *rebindings,
    section_t *section,
    intptr_t slide,
    nlist_t *symtab,
    char *strtab,
    uint32_t *indirect_symtab
) {
    const int is_data_const = (strcmp(section->segname, SEG_DATA_CONST) == 0);
    uint32_t *indirect_symbol_indices = indirect_symtab + section->reserved1;
    void **indirect_symbol_bindings = (void **)((uintptr_t)slide + section->addr);

    if (section->size == 0 || indirect_symbol_bindings == NULL) {
        return;
    }

    int made_writable = 0;
    if (is_data_const) {
        if (ensure_writable(indirect_symbol_bindings, section->size, &made_writable) != 0) {
            return;
        }
    }

    size_t count = section->size / sizeof(void *);
    for (size_t i = 0; i < count; i++) {
        uint32_t symtab_index = indirect_symbol_indices[i];
        if (symtab_index == INDIRECT_SYMBOL_ABS ||
            symtab_index == INDIRECT_SYMBOL_LOCAL ||
            symtab_index == (INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS)) {
            continue;
        }
        uint32_t strtab_offset = symtab[symtab_index].n_un.n_strx;
        char *symbol_name = strtab + strtab_offset;
        if (symbol_name[0] == '\0' || symbol_name[1] == '\0') {
            continue;
        }

        struct rebindings_entry *cur = rebindings;
        while (cur) {
            for (size_t j = 0; j < cur->rebindings_nel; j++) {
                if (strcmp(&symbol_name[1], cur->rebindings[j].name) == 0) {
                    if (cur->rebindings[j].replaced != NULL &&
                        *(cur->rebindings[j].replaced) == NULL &&
                        indirect_symbol_bindings[i] != cur->rebindings[j].replacement) {
                        *(cur->rebindings[j].replaced) = indirect_symbol_bindings[i];
                    }
                    if (!made_writable) {
                        if (ensure_writable(indirect_symbol_bindings, section->size, &made_writable) != 0) {
                            return;
                        }
                    }
                    indirect_symbol_bindings[i] = cur->rebindings[j].replacement;
                    goto symbol_loop;
                }
            }
            cur = cur->next;
        }
    symbol_loop:;
    }
}

static void rebind_symbols_for_image(
    struct rebindings_entry *rebindings,
    const struct mach_header *header,
    intptr_t slide
) {
    if (header == NULL) {
        return;
    }
    // Never touch system images in the dyld shared cache (PAC-protected on arm64e).
    if ((header->flags & MH_DYLIB_IN_CACHE) != 0) {
        return;
    }
    // Never rebind our own SpotiEQ.dylib image (prevents self-recursion).
    if (_self_image_base != NULL && (const void *)header == _self_image_base) {
        return;
    }

    Dl_info info;
    if (dladdr(header, &info) == 0) {
        return;
    }

    segment_command_t *cur_seg_cmd = NULL;
    segment_command_t *linkedit_segment = NULL;
    struct symtab_command *symtab_cmd = NULL;
    struct dysymtab_command *dysymtab_cmd = NULL;

    uintptr_t cur = (uintptr_t)header + sizeof(mach_header_t);
    for (uint32_t i = 0; i < header->ncmds; i++, cur += cur_seg_cmd->cmdsize) {
        cur_seg_cmd = (segment_command_t *)cur;
        if (cur_seg_cmd->cmd == LC_SEGMENT_ARCH_DEPENDENT) {
            if (strcmp(cur_seg_cmd->segname, SEG_LINKEDIT) == 0) {
                linkedit_segment = cur_seg_cmd;
            }
        } else if (cur_seg_cmd->cmd == LC_SYMTAB) {
            symtab_cmd = (struct symtab_command *)cur_seg_cmd;
        } else if (cur_seg_cmd->cmd == LC_DYSYMTAB) {
            dysymtab_cmd = (struct dysymtab_command *)cur_seg_cmd;
        }
    }

    if (!symtab_cmd || !dysymtab_cmd || !linkedit_segment || !dysymtab_cmd->nindirectsyms) {
        return;
    }

    uintptr_t linkedit_base = (uintptr_t)slide + linkedit_segment->vmaddr - linkedit_segment->fileoff;
    nlist_t *symtab = (nlist_t *)(linkedit_base + symtab_cmd->symoff);
    char *strtab = (char *)(linkedit_base + symtab_cmd->stroff);
    uint32_t *indirect_symtab = (uint32_t *)(linkedit_base + dysymtab_cmd->indirectsymoff);

    cur = (uintptr_t)header + sizeof(mach_header_t);
    for (uint32_t i = 0; i < header->ncmds; i++, cur += cur_seg_cmd->cmdsize) {
        cur_seg_cmd = (segment_command_t *)cur;
        if (cur_seg_cmd->cmd == LC_SEGMENT_ARCH_DEPENDENT) {
            if (strcmp(cur_seg_cmd->segname, SEG_DATA) != 0 &&
                strcmp(cur_seg_cmd->segname, SEG_DATA_CONST) != 0) {
                continue;
            }
            for (uint32_t j = 0; j < cur_seg_cmd->nsects; j++) {
                section_t *sect = (section_t *)(cur + sizeof(segment_command_t)) + j;
                uint32_t sect_type = sect->flags & SECTION_TYPE;
                if (sect_type == S_LAZY_SYMBOL_POINTERS || sect_type == S_NON_LAZY_SYMBOL_POINTERS) {
                    perform_rebinding_with_section(
                        rebindings,
                        sect,
                        slide,
                        symtab,
                        strtab,
                        indirect_symtab
                    );
                }
            }
        }
    }
}

static void _rebind_symbols_for_image(const struct mach_header *header, intptr_t slide) {
    rebind_symbols_for_image(_rebindings_head, header, slide);
}

int spotieq_rebind_symbols_image(
    void *header,
    intptr_t slide,
    struct rebinding rebindings[],
    size_t rebindings_nel
) {
    init_self_image_base();
    struct rebindings_entry *rebindings_head = NULL;
    int retval = prepend_rebindings(&rebindings_head, rebindings, rebindings_nel);
    if (retval < 0) {
        return retval;
    }
    rebind_symbols_for_image(rebindings_head, (const struct mach_header *)header, slide);
    if (rebindings_head) {
        free(rebindings_head->rebindings);
        free(rebindings_head);
    }
    return 0;
}

int spotieq_rebind_symbols(struct rebinding rebindings[], size_t rebindings_nel) {
    init_self_image_base();
    int retval = prepend_rebindings(&_rebindings_head, rebindings, rebindings_nel);
    if (retval < 0) {
        return retval;
    }
    if (!_rebindings_head->next) {
        _dyld_register_func_for_add_image(_rebind_symbols_for_image);
    } else {
        uint32_t c = _dyld_image_count();
        for (uint32_t i = 0; i < c; i++) {
            _rebind_symbols_for_image(_dyld_get_image_header(i), _dyld_get_image_vmaddr_slide(i));
        }
    }
    return retval;
}
