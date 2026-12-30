// The Volumutt engine for the SwiftUI app. Implemented and documented in engine/src/ffi.rs.
#pragma once
#include <stdbool.h>

typedef struct vm_mixer vm_mixer;

vm_mixer *_Nonnull vm_start(const char *_Nonnull settings_path);
void vm_stop(vm_mixer *_Nonnull m);

char *_Nonnull vm_doctor(const char *_Nonnull settings_path);

char *_Nonnull vm_view(const vm_mixer *_Nonnull m);
void vm_free(char *_Nonnull s);

void vm_set_visible(const vm_mixer *_Nonnull m, bool visible);
void vm_set_volume(const vm_mixer *_Nonnull m, const char *_Nonnull app, float volume);
void vm_set_muted(const vm_mixer *_Nonnull m, const char *_Nonnull app, bool muted);
char *_Nullable vm_command(const vm_mixer *_Nonnull m, const char *_Nonnull json);
void vm_reset(const vm_mixer *_Nonnull m, const char *_Nonnull app);
void vm_set_output(const vm_mixer *_Nonnull m, const char *_Nonnull app, const char *_Nullable uid);
