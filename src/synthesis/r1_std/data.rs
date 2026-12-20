//! `master.s5d`：单元目录与存储帧（LLSM2 layer1）解码。
//!
//! 字段排布对照上游 RynthVX 的 R1 读取器；所有浮点参数要求有限，越界/截断
//! 的帧一律拒绝，不做静默补零。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use super::reader::Reader;

/// 合成几何参数（文件头）。
#[derive(Clone, Debug)]
pub struct DataHeader {
    pub units: usize,
    pub hop: f32,
    pub harmonics: usize,
    pub envelope: usize,
    pub bins: usize,
    pub warp: f32,
    pub nyquist: f32,
    pub edges: Vec<f32>,
    pub lip: f32,
    pub timbre: bool,
}

impl DataHeader {
    pub fn bands(&self) -> usize {
        self.edges.len() + 1
    }

    /// 只读文件头，不加载整份数据文件。
    pub fn read(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|error| error.to_string())?;
        let mut bytes = vec![0u8; 512];
        let read = file.read(&mut bytes).map_err(|error| error.to_string())?;
        bytes.truncate(read);
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(bytes);
        let magic = r.take(4).ok_or("s5d 文件头被截断")?;
        if magic != b"s5d " {
            return Err("不是 s5d 数据文件".into());
        }
        let version = r.u32().ok_or("s5d 版本缺失")?;
        if !(1..=9).contains(&version) {
            return Err(format!("不支持的 s5d 版本 {version}"));
        }
        r.skip(24).ok_or("s5d 文件头被截断")?;
        let units = r.u32().ok_or("s5d 单元数缺失")? as usize;
        let flags = r.u32().ok_or("s5d 标志缺失")?;
        r.skip(32).ok_or("s5d 文件头被截断")?;
        let hop = r.f32().ok_or("s5d 帧步长缺失")?;
        let harmonics = r.u32().ok_or("s5d 谐波数缺失")? as usize;
        let envelope = r.u32().ok_or("s5d 包络数缺失")? as usize;
        let bins = r.u32().ok_or("s5d 噪声 bin 数缺失")? as usize;
        let warp = r.f32().ok_or("s5d 频率弯折缺失")?;
        let nyquist = r.f32().ok_or("s5d 奈奎斯特频率缺失")?;
        let channels = r.u32().ok_or("s5d 通道数缺失")? as usize;
        if units > 1_000_000
            || !(0.001..=0.02).contains(&hop)
            || !(8000.0..=48000.0).contains(&nyquist)
            || !(2..=8).contains(&channels)
            || harmonics == 0
            || harmonics > 512
            || envelope > 32
            || !(4..=512).contains(&bins)
            || warp <= 0.0
        {
            return Err("s5d 合成几何参数不受支持".into());
        }
        let edges = r.floats(channels - 1).ok_or("s5d 噪声分带被截断")?;
        if !edges.first().is_some_and(|x| *x > 0.0)
            || !edges.last().is_some_and(|x| *x < nyquist)
            || !edges.windows(2).all(|pair| pair[0] < pair[1])
        {
            return Err("s5d 噪声分带无效".into());
        }
        let lip = r.f32().ok_or("s5d 唇辐射半径缺失")?;
        if lip <= 0.0 {
            return Err("s5d 唇辐射半径无效".into());
        }
        Ok(Self {
            units,
            hop,
            harmonics,
            envelope,
            bins,
            warp,
            nyquist,
            edges,
            lip,
            timbre: flags & 255 != 0,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Band {
    pub dc: f32,
    pub amplitudes: Vec<f32>,
    pub phases: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct Noise {
    pub scale: f32,
    pub psd: Vec<f32>,
    pub bands: Vec<Band>,
}

impl Noise {
    pub fn empty(header: &DataHeader) -> Self {
        Self {
            scale: 0.0,
            psd: vec![-120.0; header.bins],
            bands: (0..header.bands())
                .map(|_| Band {
                    dc: 1e-5,
                    amplitudes: vec![0.0; header.envelope],
                    phases: vec![0.0; header.envelope],
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Wave {
    pub rate: f32,
    pub offset: f32,
    pub values: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub transition: bool,
    pub extra: bool,
    pub f0: f32,
    pub rd: f32,
    pub vt: Vec<f32>,
    pub phases: Vec<f32>,
    pub noise: Noise,
    pub wave: Option<Wave>,
    pub contour: f32,
}

pub struct DataBank {
    bytes: Vec<u8>,
    pub header: DataHeader,
    pub units: Vec<Vec<usize>>,
    ends: Vec<usize>,
}

impl DataBank {
    pub fn load(path: &Path) -> Result<Self, String> {
        let length = std::fs::metadata(path)
            .map_err(|error| error.to_string())?
            .len();
        if length > 1024 * 1024 * 1024 {
            return Err("s5d 数据文件超过 1 GB 容量上限".into());
        }
        let mut file = File::open(path).map_err(|error| error.to_string())?;
        let mut bytes = Vec::with_capacity(length as usize);
        file.read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        let header = DataHeader::parse(&bytes)?;
        let count = header.units;
        let mut r = Reader::new(&bytes);
        // 跳过文件头：魔数 4 + 版本 4 + 保留 24 + 单元数 4 + 标志 4 + 保留 32，
        // 再跳过 7 个几何字段、分带边界与唇辐射半径。
        r.skip(4 + 4 + 24 + 4 + 4 + 32)
            .ok_or("s5d 文件头被截断")?;
        r.skip(7 * 4 + header.edges.len() * 4 + 4)
            .ok_or("s5d 文件头被截断")?;
        if header.timbre {
            let present = r.u8().ok_or("s5d 音色表标志缺失")?;
            if present != 1 {
                return Err("s5d 缺少音色基变换".into());
            }
            skip_transform(&mut r)?;
            let classes = r.u32().ok_or("s5d 音色类数缺失")? as usize;
            if classes > 128 {
                return Err("s5d 音色类过多".into());
            }
            for _ in 0..classes {
                let f0 = r.f32().ok_or("s5d 音色类截断")?;
                let targets = r.u32().ok_or("s5d 音色类目标数缺失")? as usize;
                if f0 < 30.0 || !(2..=128).contains(&targets) {
                    return Err("s5d 音色类不受支持".into());
                }
                let mut previous = f32::NEG_INFINITY;
                for _ in 0..targets {
                    let position = r.f32().ok_or("s5d 音色类位置截断")?;
                    if position <= previous {
                        return Err("s5d 音色类位置未排序".into());
                    }
                    previous = position;
                    skip_transform(&mut r)?;
                }
            }
        }
        let base = r.at;
        let mut positions = Vec::with_capacity(count);
        for _ in 0..count {
            let offset = r.u32().ok_or("s5d 单元目录截断")?;
            positions.push(base + offset as usize);
        }
        if !positions.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err("s5d 单元目录未排序".into());
        }
        let mut units = Vec::with_capacity(count);
        let mut ends = Vec::with_capacity(count);
        for (index, start) in positions.iter().copied().enumerate() {
            let end = positions.get(index + 1).copied().unwrap_or(bytes.len());
            if start < base + count * 4 || start >= end || end > bytes.len() {
                return Err("s5d 单元越界".into());
            }
            r.at = start;
            let frames = r.u32().ok_or("s5d 单元帧数缺失")? as usize;
            if frames > 100_000 {
                return Err("s5d 单元帧数过多".into());
            }
            let mut offsets = Vec::with_capacity(frames);
            for _ in 0..frames {
                let offset = r.u32().ok_or("s5d 帧目录截断")?;
                offsets.push(start + offset as usize);
            }
            if offsets.first().copied() != Some(r.at)
                || !offsets.windows(2).all(|pair| pair[0] < pair[1])
                || !offsets.last().is_some_and(|offset| *offset < end)
            {
                return Err("s5d 帧目录无效".into());
            }
            units.push(offsets);
            ends.push(end);
        }
        Ok(Self {
            bytes,
            header,
            units,
            ends,
        })
    }

    /// 解码一个单元的全部存储帧。
    pub fn decode(&self, unit: usize) -> Result<Vec<Frame>, String> {
        let offsets = self.units.get(unit).ok_or("未知的 s5d 单元")?;
        let mut frames = Vec::with_capacity(offsets.len());
        for (index, start) in offsets.iter().copied().enumerate() {
            let end = offsets.get(index + 1).copied().unwrap_or(self.ends[unit]);
            frames.push(self.decode_frame(start, end)?);
        }
        Ok(frames)
    }

    fn decode_frame(&self, start: usize, end: usize) -> Result<Frame, String> {
        let mut r = Reader::new(&self.bytes[start..end]);
        let header = &self.header;
        let transition = r.u8().ok_or("s5d 帧被截断")?;
        let extra = r.u8().ok_or("s5d 帧被截断")?;
        if transition > 1 || extra > 1 {
            return Err("s5d 帧标志无效".into());
        }
        let f0 = r.f32().ok_or("s5d 帧 f0 缺失")?;
        let rd = r.f32().ok_or("s5d 帧 rd 缺失")?;
        let harmonics = r.u16().ok_or("s5d 帧谐波数缺失")? as usize;
        if harmonics > header.harmonics {
            return Err("s5d 帧谐波数超过文件头".into());
        }
        let vt = if harmonics == 0 {
            Vec::new()
        } else {
            delta(&mut r, harmonics * 3).ok_or("s5d 帧谱包络解码失败")?
        };
        let mut phases = Vec::with_capacity(harmonics);
        for _ in 0..harmonics {
            let value = r.u16().ok_or("s5d 帧相位截断")?;
            phases.push((f64::from(value as i16) / 32767.0 * std::f64::consts::PI) as f32);
        }
        let spectral = r.u8().ok_or("s5d 帧噪声标志缺失")?;
        if spectral > 1 {
            return Err("s5d 帧噪声标志无效".into());
        }
        let noise = if spectral == 1 {
            Noise::empty(header)
        } else {
            let channels = header.bands();
            let mut counts = Vec::with_capacity(channels);
            for _ in 0..channels {
                let count = r.u8().ok_or("s5d 帧噪声谐波数缺失")? as usize;
                if count > header.envelope {
                    return Err("s5d 帧噪声谐波数超过文件头".into());
                }
                counts.push(count);
            }
            let scale = r.f32().ok_or("s5d 帧噪声幅度缺失")?;
            let psd = delta(&mut r, header.bins).ok_or("s5d 帧噪声 PSD 解码失败")?;
            let scale64 = f64::from(scale);
            let mut bands = Vec::with_capacity(channels);
            for &count in &counts {
                let dc = f64::from(r.u16().ok_or("s5d 帧噪声直流截断")?) / 65535.0 * scale64;
                let mut amplitudes = Vec::with_capacity(count);
                for _ in 0..count {
                    let value = f64::from(r.u16().ok_or("s5d 帧噪声包络截断")?) / 65535.0
                        * scale64;
                    amplitudes.push(value as f32);
                }
                let mut phases = Vec::with_capacity(count);
                for _ in 0..count {
                    let value = r.u8().ok_or("s5d 帧噪声相位截断")? as i8;
                    phases.push((f64::from(value) / 127.0 * std::f64::consts::PI) as f32);
                }
                bands.push(Band {
                    dc: dc as f32,
                    amplitudes,
                    phases,
                });
            }
            Noise {
                scale,
                psd,
                bands,
            }
        };
        let wave = if transition != 0 {
            let count = r.u32().ok_or("s5d 帧波形长度缺失")? as usize;
            if count > 16_777_216 {
                return Err("s5d 帧波形过长".into());
            }
            let rate = r.f32().ok_or("s5d 帧波形采样率缺失")?;
            let offset = f32::from_bits(r.u32().ok_or("s5d 帧波形起点缺失")?);
            let scale = r.f32().ok_or("s5d 帧波形幅度缺失")?;
            if rate <= 0.0 || !offset.is_finite() || !scale.is_finite() {
                return Err("s5d 帧波形时钟无效".into());
            }
            let mut values = Vec::with_capacity(count);
            for _ in 0..count {
                let value = r.u16().ok_or("s5d 帧波形截断")? as i16;
                values.push((f64::from(value) / 32767.0 * f64::from(scale)) as f32);
            }
            Some(Wave {
                rate,
                offset,
                values,
            })
        } else {
            None
        };
        let contour = if extra != 0 {
            r.f32().ok_or("s5d 帧轮廓缺失")?
        } else {
            0.0
        };
        if r.at != end - start {
            return Err("s5d 帧没有恰好消费完自己的区段".into());
        }
        Ok(Frame {
            transition: transition != 0,
            extra: extra != 0,
            f0,
            rd,
            vt,
            phases,
            noise,
            wave,
            contour,
        })
    }
}

/// 跳跃式差分编码：bias、scale、首值，随后每步一个 i8 增量。
fn delta(r: &mut Reader, count: usize) -> Option<Vec<f32>> {
    if count == 0 || count > 12288 {
        return None;
    }
    let bias = r.f32()?;
    let scale = r.f32()?;
    let first = r.f32()?;
    let step = 0.007_812_5_f32 * scale;
    let mut values = Vec::with_capacity(count);
    values.push(first);
    for index in 1..count {
        let code = r.u8()? as i8;
        let value = (values[index - 1] + f32::from(code) * step) + bias;
        if !value.is_finite() {
            return None;
        }
        values.push(value);
    }
    Some(values)
}

/// 音色变换表：三个分段线性映射（rd、噪声、谱）加一个缩放。
fn skip_transform(r: &mut Reader) -> Result<(), String> {
    for _ in 0..3 {
        let count = r.u32().ok_or("s5d 音色映射截断")? as usize;
        if !(2..=4096).contains(&count) {
            return Err("s5d 音色映射结点数无效".into());
        }
        let mut previous = f32::NEG_INFINITY;
        for _ in 0..count {
            let x = r.f32().ok_or("s5d 音色映射截断")?;
            let _y = r.f32().ok_or("s5d 音色映射截断")?;
            if x <= previous {
                return Err("s5d 音色映射结点未排序".into());
            }
            previous = x;
        }
    }
    let scale = r.f32().ok_or("s5d 音色缩放缺失")?;
    if scale <= 0.0 {
        return Err("s5d 音色缩放无效".into());
    }
    Ok(())
}
