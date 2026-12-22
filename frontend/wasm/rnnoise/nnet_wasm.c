// Replaces upstream's nnet_default.c: same layers, with the int8 matrix
// products written for wasm SIMD. Upstream's x86 kernels compile too, but
// their maddubs has no wasm counterpart and lowers to a long emulation.
// Results are bit-identical: the model keeps pair sums within int16, so
// maddubs never saturates.

#include <wasm_simd128.h>

#include "vec.h"

// Eight output rows: sum over `blocks` groups of 4 inputs, w is [blocks][8][4].
// With `idx`, group j reads its inputs at x[idx[j]].
static inline void dot8x4(float *out, const opus_int8 *w, const int *idx, int blocks,
                          const float *scale, const opus_int16 *x) {
  v128_t a = wasm_i32x4_splat(0), b = a, c = a, d = a;
  for (int j = 0; j < blocks; j++, w += 32) {
    const v128_t xj = wasm_v128_load64_splat(x + (idx ? idx[j] : 4 * j));
    a = wasm_i32x4_add(a, wasm_i32x4_dot_i16x8(xj, wasm_i16x8_load8x8(w)));
    b = wasm_i32x4_add(b, wasm_i32x4_dot_i16x8(xj, wasm_i16x8_load8x8(w + 8)));
    c = wasm_i32x4_add(c, wasm_i32x4_dot_i16x8(xj, wasm_i16x8_load8x8(w + 16)));
    d = wasm_i32x4_add(d, wasm_i32x4_dot_i16x8(xj, wasm_i16x8_load8x8(w + 24)));
  }
  // Each accumulator holds two rows as two pair sums.
  const v128_t lo = wasm_i32x4_add(wasm_i32x4_shuffle(a, b, 0, 2, 4, 6), wasm_i32x4_shuffle(a, b, 1, 3, 5, 7));
  const v128_t hi = wasm_i32x4_add(wasm_i32x4_shuffle(c, d, 0, 2, 4, 6), wasm_i32x4_shuffle(c, d, 1, 3, 5, 7));
  wasm_v128_store(out, wasm_f32x4_mul(wasm_f32x4_convert_i32x4(lo), wasm_v128_load(scale)));
  wasm_v128_store(out + 4, wasm_f32x4_mul(wasm_f32x4_convert_i32x4(hi), wasm_v128_load(scale + 4)));
}

static inline void quantize(opus_int16 *q, const float *x, int n) {
  unsigned char u8[MAX_INPUTS];
  vector_ps_to_epi8(u8, x, n);
  for (int i = 0; i < n; i++) q[i] = u8[i];
}

static void wasm_cgemv8x4(float *out, const opus_int8 *w, const float *scale, int rows, int cols, const float *x) {
  opus_int16 q[MAX_INPUTS];
  quantize(q, x, cols);
  for (int i = 0; i < rows; i += 8, w += 8 * cols) dot8x4(out + i, w, NULL, cols / 4, scale + i, q);
}

static void wasm_sparse_cgemv8x4(float *out, const opus_int8 *w, const int *idx, const float *scale, int rows,
                                 int cols, const float *x) {
  opus_int16 q[MAX_INPUTS];
  quantize(q, x, cols);
  for (int i = 0; i < rows; i += 8) {
    const int blocks = *idx++;
    dot8x4(out + i, w, idx, blocks, scale + i, q);
    idx += blocks;
    w += 32 * blocks;
  }
}

#define cgemv8x4 wasm_cgemv8x4
#define sparse_cgemv8x4 wasm_sparse_cgemv8x4
#define RTCD_ARCH c
#include "nnet_arch.h"
