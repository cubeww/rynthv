//! 小端二进制读取器，对应 `master.s5l` / `master.s5d` 的字段排布。

pub(super) struct Reader<'a> {
    data: &'a [u8],
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        if end > self.data.len() {
            return None;
        }
        let out = &self.data[self.at..end];
        self.at = end;
        Some(out)
    }

    pub fn skip(&mut self, count: usize) -> Option<()> {
        self.take(count).map(|_| ())
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    /// 有限 f32；声库里的所有浮点参数都要求有限。
    pub fn f32(&mut self) -> Option<f32> {
        let value = f32::from_bits(self.u32()?);
        value.is_finite().then_some(value)
    }

    pub fn floats(&mut self, count: usize) -> Option<Vec<f32>> {
        if count > self.data.len().saturating_sub(self.at) / 4 {
            return None;
        }
        (0..count).map(|_| self.f32()).collect()
    }

    /// 以 0 结尾的 UTF-8 字符串，长度上限 255 字节。
    pub fn name(&mut self) -> Option<String> {
        let end = self.data[self.at..].iter().position(|byte| *byte == 0)?;
        if end > 255 {
            return None;
        }
        let text = std::str::from_utf8(self.take(end)?).ok()?.to_owned();
        self.u8()?;
        Some(text)
    }
}
