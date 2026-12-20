//! 处理效果链期间临时打开「非规格化数清零」（FTZ/DAZ）。
//!
//! 反馈混响与滤波器的尾音会衰减到 1e-38 以下的非规格化数；ARM64 与 x86
//! 默认按慢速路径处理这些数，长尾音会让效果处理明显卡顿。与上游 RynthV
//! 的 `floating_point::Guard` 相同，处理期间置位、离开作用域时恢复原状。

pub(crate) struct Guard(u64);

impl Guard {
    pub fn enter() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            let mut previous = 0u32;
            unsafe {
                std::arch::asm!(
                    "stmxcsr [{}]",
                    in(reg) &mut previous,
                    options(nostack, preserves_flags)
                );
            }
            let current = previous | 0x8040;
            unsafe {
                std::arch::asm!(
                    "ldmxcsr [{}]",
                    in(reg) &current,
                    options(nostack, preserves_flags)
                );
            }
            Self(u64::from(previous))
        }
        #[cfg(target_arch = "aarch64")]
        {
            let previous: u64;
            unsafe {
                std::arch::asm!(
                    "mrs {}, fpcr",
                    out(reg) previous,
                    options(nomem, nostack, preserves_flags)
                );
            }
            // FPCR bit 24 = FZ（Flush-to-zero）：非规格化结果按 0 处理。
            let current = previous | (1 << 24);
            unsafe {
                std::arch::asm!(
                    "msr fpcr, {}",
                    in(reg) current,
                    options(nomem, nostack, preserves_flags)
                );
            }
            Self(previous)
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            Self(0)
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        {
            let previous = self.0 as u32;
            unsafe {
                std::arch::asm!(
                    "ldmxcsr [{}]",
                    in(reg) &previous,
                    options(nostack, preserves_flags)
                );
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            let previous = self.0;
            unsafe {
                std::arch::asm!(
                    "msr fpcr, {}",
                    in(reg) previous,
                    options(nomem, nostack, preserves_flags)
                );
            }
        }
    }
}
