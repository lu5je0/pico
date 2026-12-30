// Thin JNI adapters. Protocol parsing and validation live in shared/pico-core.
#include <jni.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdlib.h>

#include "core_sessions.inc"
#include "core_viewport.inc"
#include "core_zmodem.inc"
#include "core_paste.inc"
