//! 有界的小端帧编码。读取长度先检查剩余字节，再分配；禁止有损数值转换。
use super::MAX_RESULT_BYTES;

pub(crate) struct Writer(Vec<u8>);
impl Writer {
    pub fn new(magic: &[u8; 8]) -> Self {
        let mut w = Self(magic.to_vec());
        w.u32(crate::PLUGIN_ABI_VERSION);
        w
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn count(&mut self, n: usize) -> Result<(), String> {
        self.u32(u32::try_from(n).map_err(|_| "插件帧长度超出 u32")?);
        Ok(())
    }
    pub fn blob(&mut self, bytes: &[u8]) -> Result<(), String> {
        let size = self
            .0
            .len()
            .checked_add(4)
            .and_then(|n| n.checked_add(bytes.len()))
            .ok_or("插件帧长度溢出")?;
        if size > MAX_RESULT_BYTES {
            return Err("插件帧超出资源上限".into());
        }
        self.count(bytes.len())?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    pub fn text(&mut self, text: &str) -> Result<(), String> {
        self.blob(text.as_bytes())
    }
    pub fn finish(self) -> Result<Vec<u8>, String> {
        if self.0.len() > MAX_RESULT_BYTES {
            return Err("插件帧超出资源上限".into());
        }
        Ok(self.0)
    }
}

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    allocation_remaining: usize,
}
impl<'a> Reader<'a> {
    /// 严格 presence/布尔标签；类型、签名和目标复用同一解释。
    pub fn boolean(&mut self) -> Result<bool, String> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid boolean tag".into()),
        }
    }
    pub fn new(bytes: &'a [u8], magic: &[u8; 8]) -> Result<Self, String> {
        if bytes.len() > MAX_RESULT_BYTES {
            return Err("插件帧超出资源上限".into());
        }
        let mut r = Self {
            bytes,
            pos: 0,
            allocation_remaining: MAX_RESULT_BYTES,
        };
        if r.take(8)? != magic {
            return Err("插件帧魔数错误".into());
        }
        if r.u32()? != crate::PLUGIN_ABI_VERSION {
            return Err("插件帧版本不匹配".into());
        }
        Ok(r)
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("插件帧偏移溢出")?;
        let slice = self.bytes.get(self.pos..end).ok_or("插件帧截断")?;
        self.pos = end;
        Ok(slice)
    }
    pub fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn size(&mut self) -> Result<usize, String> {
        usize::try_from(self.u64()?).map_err(|_| "插件偏移超出宿主地址宽度".into())
    }
    pub fn count(&mut self, minimum: usize) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n > (self.bytes.len() - self.pos) / minimum {
            return Err("插件计数超过剩余帧容量".into());
        }
        Ok(n)
    }
    pub fn blob(&mut self) -> Result<&'a [u8], String> {
        let n = self.count(1)?;
        self.take(n)
    }
    pub fn text(&mut self) -> Result<String, String> {
        let bytes = self.blob()?;
        self.allocate::<u8>(bytes.len())?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| "插件字符串非 UTF-8".into())
    }
    /// 新增的递归签名容器按接收进程元素大小累计计费；帧内计数不是分配许可。
    pub fn allocate<T>(&mut self, count: usize) -> Result<(), String> {
        let bytes = count
            .checked_mul(std::mem::size_of::<T>())
            .ok_or("signature allocation overflow")?;
        self.allocation_remaining = self
            .allocation_remaining
            .checked_sub(bytes)
            .ok_or("signature allocation budget exceeded")?;
        Ok(())
    }
    pub fn finish(self) -> Result<(), String> {
        if self.pos != self.bytes.len() {
            return Err("插件帧含尾随数据".into());
        }
        Ok(())
    }
}
