//! 请求取消的 C 所有权桥：跨库只传不透明地址与函数指针，分配和释放留在各自库内。
use crate::CancellationToken;
use std::ffi::c_void;
use std::sync::Arc;

type RetainFn = unsafe extern "C" fn(*const c_void);
type PollFn = unsafe extern "C" fn(*const c_void) -> u8;

/// 宿主发布的取消信号。每次 retain 必须由一次 release 配对；回调须线程安全、不可展开。
/// 指针宽度采用当前 C 宿主 ABI，与正在编译的目标架构、位宽或端序无关。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginCancellation {
    pub context: *const c_void,
    pub retain: Option<RetainFn>,
    pub release: Option<RetainFn>,
    pub is_cancelled: Option<PollFn>,
}

/// 发布时保活宿主信号；插件通过 C retain 取得自己的引用，不借用本对象的生命周期。
pub struct RequestCancellation(Arc<CancellationToken>);

impl RequestCancellation {
    pub fn new(token: &CancellationToken) -> Self {
        Self(Arc::new(token.clone()))
    }

    /// 返回借用的 C 描述，调用期间必须保留本拥有者；导入者自行 retain 后可独立存活。
    pub fn as_raw(&self) -> PluginCancellation {
        PluginCancellation {
            context: Arc::as_ptr(&self.0).cast(),
            retain: Some(retain),
            release: Some(release),
            is_cancelled: Some(is_cancelled),
        }
    }
}

unsafe extern "C" fn retain(context: *const c_void) {
    unsafe { Arc::increment_strong_count(context.cast::<CancellationToken>()) };
}

unsafe extern "C" fn release(context: *const c_void) {
    unsafe { Arc::decrement_strong_count(context.cast::<CancellationToken>()) };
}

unsafe extern "C" fn is_cancelled(context: *const c_void) -> u8 {
    u8::from(unsafe { &*context.cast::<CancellationToken>() }.is_cancelled())
}

struct ForeignCancellation {
    context: *const c_void,
    release: RetainFn,
    poll: PollFn,
}

// 导入的安全前提保证回调可并发调用、信号与回调代码存活至最后一次 release。
unsafe impl Send for ForeignCancellation {}
unsafe impl Sync for ForeignCancellation {}

impl ForeignCancellation {
    fn is_cancelled(&self) -> bool {
        unsafe { (self.poll)(self.context) != 0 }
    }
}

impl Drop for ForeignCancellation {
    fn drop(&mut self) {
        unsafe { (self.release)(self.context) };
    }
}

impl PluginCancellation {
    /// 导入一份独立拥有的信号；元数据不完整时不调用任何回调。
    ///
    /// # Safety
    /// context 必须有效，retain/release 成对且线程安全。全部回调不可 panic，
    /// 信号及回调所在库必须存活至导入信号的最后一次 release；不能借用调用栈。
    pub unsafe fn import(&self) -> Result<CancellationToken, String> {
        let (Some(retain), Some(release), Some(poll)) =
            (self.retain, self.release, self.is_cancelled)
        else {
            return Err("插件取消信号缺少所有权或查询回调".into());
        };
        if self.context.is_null() {
            return Err("插件取消信号缺少上下文".into());
        }
        unsafe { retain(self.context) };
        let source = ForeignCancellation {
            context: self.context,
            release,
            poll,
        };
        Ok(CancellationToken::from_source(move || {
            source.is_cancelled()
        }))
    }
}

#[cfg(test)]
mod tests;
