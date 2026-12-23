#ifndef SPOTIEQ_HOOK_H
#define SPOTIEQ_HOOK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Rust DSP engine C-FFI (from libspotieq_dsp.a)
void spotieq_init(const char *data_dir_cstr);
char *spotieq_get_snapshot(void);
bool spotieq_set_config(const char *json_cstr);
char *spotieq_apply_apo_text(const char *name_cstr, const char *raw_text_cstr);
char *spotieq_format_apo_text(void);
void spotieq_save_preset(const char *id_cstr, const char *name_cstr, const char *raw_text_cstr);
void spotieq_delete_preset(const char *id_cstr);
void spotieq_eval_curve(const double *freqs_hz, double *out_db, size_t count);
void spotieq_free_string(char *ptr);

// Real-time audio buffer entry points
void spotieq_process_f32_planar(
    float *left_ptr,
    float *right_ptr,
    size_t frame_count,
    double sample_rate,
    uint32_t hook_code
);

void spotieq_process_f32_interleaved(
    float *ptr,
    size_t frame_count,
    double sample_rate,
    uint32_t hook_code
);

void spotieq_process_i16_interleaved(
    int16_t *ptr,
    size_t frame_count,
    double sample_rate,
    uint32_t hook_code
);

void spotieq_process_i16_planar(
    int16_t *left_ptr,
    int16_t *right_ptr,
    size_t frame_count,
    double sample_rate,
    uint32_t hook_code
);

void spotieq_process_i32_planar(
    int32_t *left_ptr,
    int32_t *right_ptr,
    size_t frame_count,
    double sample_rate,
    uint32_t frac_bits,
    uint32_t hook_code
);

void spotieq_process_i32_interleaved(
    int32_t *ptr,
    size_t frame_count,
    double sample_rate,
    uint32_t frac_bits,
    uint32_t hook_code
);

// Swift UI entrypoint (@_cdecl("spotieq_install_ui"))
void spotieq_install_ui(void);

#ifdef __cplusplus
}
#endif

#endif // SPOTIEQ_HOOK_H
