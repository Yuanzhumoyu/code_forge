//! 进程内运行时查询。地址只在原结果仍存活且库未卸载时有效，不进入持久化产物。
use super::codec::{Reader, Writer};

pub fn encode_runtime_request(handle: u64, name: &str) -> Result<Vec<u8>, String> {
    validate(handle, name)?;
    let mut w = Writer::new(b"FGRUN001");
    w.u64(handle);
    w.text(name)?;
    w.finish()
}

pub(super) fn decode_request(bytes: &[u8]) -> Result<(u64, String), String> {
    let mut r = Reader::new(bytes, b"FGRUN001")?;
    let handle = r.u64()?;
    let name = r.text()?;
    r.finish()?;
    validate(handle, &name)?;
    Ok((handle, name))
}

fn validate(handle: u64, name: &str) -> Result<(), String> {
    if handle == 0 || name.is_empty() || name.as_bytes().contains(&0) {
        return Err("invalid runtime capability request".into());
    }
    Ok(())
}

pub(super) fn encode_address(address: usize) -> Result<Vec<u8>, String> {
    let mut w = Writer::new(b"FGADR001");
    w.u64(u64::try_from(address).map_err(|_| "runtime address exceeds wire carrier")?);
    w.finish()
}

pub fn decode_runtime_address(bytes: &[u8]) -> Result<usize, String> {
    let mut r = Reader::new(bytes, b"FGADR001")?;
    // u64 是协议载体；32 位进程必须拒绝不可表示的地址，不可截断，也不读目标指针宽度。
    let address =
        usize::try_from(r.u64()?).map_err(|_| "runtime address exceeds host pointer width")?;
    r.finish()?;
    if address == 0 {
        return Err("zero plugin runtime address".into());
    }
    Ok(address)
}
