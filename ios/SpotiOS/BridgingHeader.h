#ifndef SPOTIOS_BRIDGING_HEADER_H
#define SPOTIOS_BRIDGING_HEADER_H

#include <stddef.h>
#include <stdint.h>

char *spotios_init(const char *data_dir_cstr);
char *spotios_get_state(void);
char *spotios_command(const char *json_cstr);
size_t spotios_audio_pull(float *out_ptr, size_t frame_count);
size_t spotios_audio_pull_planar(float *left_ptr, float *right_ptr, size_t frame_count);
void spotios_eval_eq_curve(const double *freqs_hz, double *out_db, size_t count);
void spotios_free_string(char *ptr);

#endif
