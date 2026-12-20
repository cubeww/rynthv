//! aarch64 稠密仿射微内核：按帧分块复用权重。
//!
//! 权重是行主序（每个输出通道一行）。此前每一帧都对每一行单独做一次点积，
//! 同一行权重被从头读 4 遍；大矩阵（几千万元素）明显受内存带宽限制。
//! 这里 4 帧一组：一行权重只加载一次，同时累加到 4 个帧累加器（16 个向量
//! 寄存器），权重访存降到 1/4。单帧路径一次处理 4 行、每行两路累加器掩盖
//! FMA 延迟，主要服务 GRU 这类逐帧串行调用。
//!
//! 浮点归约顺序与 `baseline_dot_from` 不同（NEON 4 通道水平相加），误差在
//! 1e-6 量级，不影响听感。

use std::arch::aarch64::*;

/// 4 帧 × 4 输出通道的点积块。返回 16 个和，索引为 `行 * 4 + 帧`。
#[inline(always)]
pub(super) unsafe fn block_4x4(rows: [&[f32]; 4], frames: [&[f32]; 4], k: usize) -> [f32; 16] {
    let z = vdupq_n_f32(0.0);
    let (mut a00, mut a01, mut a02, mut a03) = (z, z, z, z);
    let (mut a10, mut a11, mut a12, mut a13) = (z, z, z, z);
    let (mut a20, mut a21, mut a22, mut a23) = (z, z, z, z);
    let (mut a30, mut a31, mut a32, mut a33) = (z, z, z, z);
    let p0 = rows[0].as_ptr();
    let p1 = rows[1].as_ptr();
    let p2 = rows[2].as_ptr();
    let p3 = rows[3].as_ptr();
    let x0p = frames[0].as_ptr();
    let x1p = frames[1].as_ptr();
    let x2p = frames[2].as_ptr();
    let x3p = frames[3].as_ptr();
    let full = k / 4 * 4;
    let mut i = 0usize;
    while i < full {
        let x0 = vld1q_f32(x0p.add(i));
        let x1 = vld1q_f32(x1p.add(i));
        let x2 = vld1q_f32(x2p.add(i));
        let x3 = vld1q_f32(x3p.add(i));
        let w = vld1q_f32(p0.add(i));
        a00 = vfmaq_f32(a00, w, x0);
        a01 = vfmaq_f32(a01, w, x1);
        a02 = vfmaq_f32(a02, w, x2);
        a03 = vfmaq_f32(a03, w, x3);
        let w = vld1q_f32(p1.add(i));
        a10 = vfmaq_f32(a10, w, x0);
        a11 = vfmaq_f32(a11, w, x1);
        a12 = vfmaq_f32(a12, w, x2);
        a13 = vfmaq_f32(a13, w, x3);
        let w = vld1q_f32(p2.add(i));
        a20 = vfmaq_f32(a20, w, x0);
        a21 = vfmaq_f32(a21, w, x1);
        a22 = vfmaq_f32(a22, w, x2);
        a23 = vfmaq_f32(a23, w, x3);
        let w = vld1q_f32(p3.add(i));
        a30 = vfmaq_f32(a30, w, x0);
        a31 = vfmaq_f32(a31, w, x1);
        a32 = vfmaq_f32(a32, w, x2);
        a33 = vfmaq_f32(a33, w, x3);
        i += 4;
    }
    let mut out = [
        vaddvq_f32(a00),
        vaddvq_f32(a01),
        vaddvq_f32(a02),
        vaddvq_f32(a03),
        vaddvq_f32(a10),
        vaddvq_f32(a11),
        vaddvq_f32(a12),
        vaddvq_f32(a13),
        vaddvq_f32(a20),
        vaddvq_f32(a21),
        vaddvq_f32(a22),
        vaddvq_f32(a23),
        vaddvq_f32(a30),
        vaddvq_f32(a31),
        vaddvq_f32(a32),
        vaddvq_f32(a33),
    ];
    while i < k {
        let x0 = *x0p.add(i);
        let x1 = *x1p.add(i);
        let x2 = *x2p.add(i);
        let x3 = *x3p.add(i);
        out[0] += *p0.add(i) * x0;
        out[1] += *p0.add(i) * x1;
        out[2] += *p0.add(i) * x2;
        out[3] += *p0.add(i) * x3;
        out[4] += *p1.add(i) * x0;
        out[5] += *p1.add(i) * x1;
        out[6] += *p1.add(i) * x2;
        out[7] += *p1.add(i) * x3;
        out[8] += *p2.add(i) * x0;
        out[9] += *p2.add(i) * x1;
        out[10] += *p2.add(i) * x2;
        out[11] += *p2.add(i) * x3;
        out[12] += *p3.add(i) * x0;
        out[13] += *p3.add(i) * x1;
        out[14] += *p3.add(i) * x2;
        out[15] += *p3.add(i) * x3;
        i += 1;
    }
    out
}

/// 单帧 × 4 输出通道：每行两路累加器（奇偶 4 元块），掩盖 FMA 延迟。
#[inline(always)]
pub(super) unsafe fn rows4_single(rows: [&[f32]; 4], x: &[f32], k: usize) -> [f32; 4] {
    let z = vdupq_n_f32(0.0);
    let (mut a0, mut b0, mut a1, mut b1) = (z, z, z, z);
    let (mut a2, mut b2, mut a3, mut b3) = (z, z, z, z);
    let p0 = rows[0].as_ptr();
    let p1 = rows[1].as_ptr();
    let p2 = rows[2].as_ptr();
    let p3 = rows[3].as_ptr();
    let xp = x.as_ptr();
    let mut i = 0usize;
    while i + 8 <= k {
        let lo = vld1q_f32(xp.add(i));
        let hi = vld1q_f32(xp.add(i + 4));
        a0 = vfmaq_f32(a0, vld1q_f32(p0.add(i)), lo);
        b0 = vfmaq_f32(b0, vld1q_f32(p0.add(i + 4)), hi);
        a1 = vfmaq_f32(a1, vld1q_f32(p1.add(i)), lo);
        b1 = vfmaq_f32(b1, vld1q_f32(p1.add(i + 4)), hi);
        a2 = vfmaq_f32(a2, vld1q_f32(p2.add(i)), lo);
        b2 = vfmaq_f32(b2, vld1q_f32(p2.add(i + 4)), hi);
        a3 = vfmaq_f32(a3, vld1q_f32(p3.add(i)), lo);
        b3 = vfmaq_f32(b3, vld1q_f32(p3.add(i + 4)), hi);
        i += 8;
    }
    if i + 4 <= k {
        let lo = vld1q_f32(xp.add(i));
        a0 = vfmaq_f32(a0, vld1q_f32(p0.add(i)), lo);
        a1 = vfmaq_f32(a1, vld1q_f32(p1.add(i)), lo);
        a2 = vfmaq_f32(a2, vld1q_f32(p2.add(i)), lo);
        a3 = vfmaq_f32(a3, vld1q_f32(p3.add(i)), lo);
        i += 4;
    }
    let mut out = [
        vaddvq_f32(vaddq_f32(a0, b0)),
        vaddvq_f32(vaddq_f32(a1, b1)),
        vaddvq_f32(vaddq_f32(a2, b2)),
        vaddvq_f32(vaddq_f32(a3, b3)),
    ];
    while i < k {
        let value = *xp.add(i);
        out[0] += *p0.add(i) * value;
        out[1] += *p1.add(i) * value;
        out[2] += *p2.add(i) * value;
        out[3] += *p3.add(i) * value;
        i += 1;
    }
    out
}
