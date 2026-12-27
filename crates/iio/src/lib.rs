//! Safe wrapper around the parts of libiio 0.x the radio needs.
//!
//! Devices and channels are owned by their context, so they borrow it, and a
//! buffer borrows its device. None of the types are `Send`: libiio contexts
//! may not be used from several threads at once.

#[allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    clippy::all
)]
mod ffi {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::{fmt, io, time::Duration};

#[derive(Debug)]
pub struct Error {
    what: String,
    source: io::Error,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The device answered, but not with something usable.
    pub fn invalid(what: impl Into<String>) -> Self {
        error(what, io::ErrorKind::InvalidData.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.what, self.source)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn error(what: impl Into<String>, source: io::Error) -> Error {
    Error {
        what: what.into(),
        source,
    }
}

fn missing(what: impl Into<String>) -> Error {
    error(what, io::ErrorKind::NotFound.into())
}

/// libiio returns a negative errno on failure.
fn check(ret: i64, what: impl FnOnce() -> String) -> Result<usize> {
    usize::try_from(ret).map_err(|_| {
        error(
            what(),
            io::Error::from_raw_os_error(ret.unsigned_abs() as i32),
        )
    })
}

fn c_string(s: &str) -> Result<CString> {
    CString::new(s).map_err(|e| error(format!("{s:?}"), e.into()))
}

pub struct Context(NonNull<ffi::iio_context>);

impl Context {
    /// Connect to a URI such as `ip:192.168.2.1` or `usb:`.
    pub fn open(uri: &str, timeout: Duration) -> Result<Self> {
        let c_uri = c_string(uri)?;
        // SAFETY: the string is NUL-terminated and outlives the call.
        let raw = unsafe { ffi::iio_create_context_from_uri(c_uri.as_ptr()) };
        let ctx = NonNull::new(raw)
            .map(Context)
            .ok_or_else(|| error(format!("connecting to {uri}"), io::Error::last_os_error()))?;
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the context is valid until dropped.
        let ret = unsafe { ffi::iio_context_set_timeout(ctx.0.as_ptr(), ms) };
        check(ret.into(), || "setting the timeout".into())?;
        Ok(ctx)
    }

    /// Context attribute such as `fw_version`.
    pub fn attr(&self, name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        // SAFETY: valid context and string. The result is NULL or a string
        // owned by the context, and is copied before returning.
        unsafe {
            let p = ffi::iio_context_get_attr_value(self.0.as_ptr(), name.as_ptr());
            (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
        }
    }

    pub fn device(&self, name: &str) -> Result<Device<'_>> {
        let c_name = c_string(name)?;
        // SAFETY: valid context and string.
        let raw = unsafe { ffi::iio_context_find_device(self.0.as_ptr(), c_name.as_ptr()) };
        Ok(Device {
            raw: NonNull::new(raw).ok_or_else(|| missing(format!("device {name}")))?,
            name: name.into(),
            _context: PhantomData,
        })
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: owned, and nothing that borrows it can still exist.
        unsafe { ffi::iio_context_destroy(self.0.as_ptr()) }
    }
}

pub struct Device<'a> {
    raw: NonNull<ffi::iio_device>,
    name: String,
    _context: PhantomData<&'a Context>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Input,
    Output,
}

impl<'a> Device<'a> {
    pub fn channel(&self, id: &str, direction: Direction) -> Result<Channel<'a>> {
        let c_id = c_string(id)?;
        let output = direction == Direction::Output;
        // SAFETY: valid device and string.
        let raw = unsafe { ffi::iio_device_find_channel(self.raw.as_ptr(), c_id.as_ptr(), output) };
        let name = format!("{}/{id}", self.name);
        Ok(Channel {
            raw: NonNull::new(raw).ok_or_else(|| missing(format!("channel {name}")))?,
            name,
            _context: PhantomData,
        })
    }

    pub fn read_register(&self, address: u32) -> Result<u32> {
        let mut value = 0;
        // SAFETY: valid device and out-pointer.
        let ret = unsafe { ffi::iio_device_reg_read(self.raw.as_ptr(), address, &mut value) };
        check(ret.into(), || {
            format!("reading {} register {address:#x}", self.name)
        })?;
        Ok(value)
    }

    pub fn write_register(&self, address: u32, value: u32) -> Result<()> {
        // SAFETY: valid device.
        let ret = unsafe { ffi::iio_device_reg_write(self.raw.as_ptr(), address, value) };
        check(ret.into(), || {
            format!("writing {} register {address:#x}", self.name)
        })?;
        Ok(())
    }

    /// Start streaming from exactly the `i` and `q` channels.
    ///
    /// Takes the device, so there can be only one stream per handle.
    pub fn stream_iq(
        self,
        i: Channel<'a>,
        q: Channel<'a>,
        samples: usize,
        kernel_buffers: u32,
    ) -> Result<InputStream<'a>> {
        IqBuffer::new(self, i, q, samples, kernel_buffers).map(InputStream)
    }

    /// Start streaming to exactly the `i` and `q` channels. Nothing goes out
    /// before the first `write`.
    pub fn output_iq(
        self,
        i: Channel<'a>,
        q: Channel<'a>,
        samples: usize,
        kernel_buffers: u32,
    ) -> Result<OutputStream<'a>> {
        IqBuffer::new(self, i, q, samples, kernel_buffers).map(OutputStream)
    }
}

pub struct Channel<'a> {
    raw: NonNull<ffi::iio_channel>,
    name: String,
    _context: PhantomData<&'a Context>,
}

impl Channel<'_> {
    pub fn read(&self, attr: &str) -> Result<String> {
        let c_attr = c_string(attr)?;
        let mut buf = [0u8; 4096];
        // SAFETY: valid channel and string; the length matches the buffer.
        let ret = unsafe {
            ffi::iio_channel_attr_read(
                self.raw.as_ptr(),
                c_attr.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        let n = check(ret as i64, || format!("reading {}/{attr}", self.name))?;
        let text = &buf[..n.min(buf.len())];
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        Ok(String::from_utf8_lossy(&text[..end]).trim().into())
    }

    /// Read a number, ignoring a unit such as the `dB` in `-10.000000 dB`.
    pub fn read_number(&self, attr: &str) -> Result<f64> {
        let text = self.read(attr)?;
        text.split_whitespace()
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| {
                error(
                    format!("{}/{attr} is {text:?}", self.name),
                    io::ErrorKind::InvalidData.into(),
                )
            })
    }

    pub fn write(&self, attr: &str, value: impl fmt::Display) -> Result<()> {
        let value = value.to_string();
        let (c_attr, c_value) = (c_string(attr)?, c_string(&value)?);
        // SAFETY: valid channel and NUL-terminated strings.
        let ret = unsafe {
            ffi::iio_channel_attr_write(self.raw.as_ptr(), c_attr.as_ptr(), c_value.as_ptr())
        };
        check(ret as i64, || {
            format!("setting {}/{attr} to {value}", self.name)
        })?;
        Ok(())
    }

    /// Factor from raw samples to full scale 1.0. Only signed little-endian
    /// samples in 16 bits are supported, which is what the AD936x cores use.
    fn scale(&self) -> Result<f32> {
        // SAFETY: never NULL, and lives as long as the context.
        let format = unsafe { &*ffi::iio_channel_get_data_format(self.raw.as_ptr()) };
        let supported = format.length == 16
            && (1..=16).contains(&format.bits)
            && format.shift == 0
            && format.is_signed
            && !format.is_be
            && format.repeat <= 1;
        if !supported {
            return Err(error(
                format!("sample format of {}", self.name),
                io::ErrorKind::Unsupported.into(),
            ));
        }
        Ok(1.0 / (1u32 << (format.bits - 1)) as f32)
    }
}

/// A buffer with one I and one Q channel.
struct IqBuffer<'a> {
    raw: NonNull<ffi::iio_buffer>,
    device: Device<'a>,
    i: Channel<'a>,
    q: Channel<'a>,
    scale: f32,
}

impl<'a> IqBuffer<'a> {
    fn new(
        device: Device<'a>,
        i: Channel<'a>,
        q: Channel<'a>,
        samples: usize,
        kernel_buffers: u32,
    ) -> Result<Self> {
        let d = device.raw.as_ptr();
        // SAFETY: valid device, with every index below the reported count, and
        // both channels belong to a live context.
        let raw = unsafe {
            for n in 0..ffi::iio_device_get_channels_count(d) {
                ffi::iio_channel_disable(ffi::iio_device_get_channel(d, n));
            }
            ffi::iio_channel_enable(i.raw.as_ptr());
            ffi::iio_channel_enable(q.raw.as_ptr());
            let ret = ffi::iio_device_set_kernel_buffers_count(d, kernel_buffers);
            check(ret.into(), || {
                format!("setting {} buffer count", device.name)
            })?;
            ffi::iio_device_create_buffer(d, samples, false)
        };
        let raw = NonNull::new(raw).ok_or_else(|| {
            error(
                format!("creating a buffer on {}", device.name),
                io::Error::last_os_error(),
            )
        })?;
        // Constructed first, so that an error below still frees the buffer.
        let buffer = IqBuffer {
            raw,
            device,
            scale: i.scale()?,
            i,
            q,
        };
        if buffer.q.scale()? != buffer.scale {
            return Err(missing("matching I and Q formats"));
        }
        Ok(buffer)
    }

    /// Visit the place of each (I, Q) pair. Both pointers are good for two
    /// bytes, and may be unaligned.
    fn for_each(&mut self, mut visit: impl FnMut(*mut i16, *mut i16)) -> Result<()> {
        let raw = self.raw.as_ptr();
        // SAFETY: valid buffer, exclusively borrowed, and both channels belong
        // to it. The pointers stay valid until the next refill or push.
        let (mut i, mut q, end, step) = unsafe {
            (
                ffi::iio_buffer_first(raw, self.i.raw.as_ptr()) as *mut u8,
                ffi::iio_buffer_first(raw, self.q.raw.as_ptr()) as *mut u8,
                ffi::iio_buffer_end(raw) as usize,
                ffi::iio_buffer_step(raw),
            )
        };
        let step = usize::try_from(step).unwrap_or(0);
        if step == 0 {
            return Err(error("buffer layout", io::ErrorKind::InvalidData.into()));
        }
        while (i as usize).max(q as usize) + 2 <= end {
            visit(i.cast(), q.cast());
            i = i.wrapping_add(step);
            q = q.wrapping_add(step);
        }
        Ok(())
    }
}

impl Drop for IqBuffer<'_> {
    fn drop(&mut self) {
        // SAFETY: owned, and its context is still borrowed.
        unsafe { ffi::iio_buffer_destroy(self.raw.as_ptr()) }
    }
}

pub struct InputStream<'a>(IqBuffer<'a>);

impl<'a> InputStream<'a> {
    pub fn device(&self) -> &Device<'a> {
        &self.0.device
    }

    /// Wait for the next buffer and pass each (I, Q) pair to `sink`.
    pub fn read(&mut self, mut sink: impl FnMut(f32, f32)) -> Result<()> {
        // SAFETY: valid buffer, exclusively borrowed.
        let ret = unsafe { ffi::iio_buffer_refill(self.0.raw.as_ptr()) };
        check(ret as i64, || {
            format!("receiving from {}", self.0.device.name)
        })?;
        let scale = self.0.scale;
        self.0.for_each(|i, q| {
            // SAFETY: `for_each` promises two readable bytes at each.
            let (a, b) = unsafe { (i.read_unaligned(), q.read_unaligned()) };
            sink(
                f32::from(i16::from_le(a)) * scale,
                f32::from(i16::from_le(b)) * scale,
            );
        })
    }
}

pub struct OutputStream<'a>(IqBuffer<'a>);

impl<'a> OutputStream<'a> {
    pub fn device(&self) -> &Device<'a> {
        &self.0.device
    }

    /// Fill a buffer with (I, Q) pairs from `source`, clipped to full scale
    /// 1.0, and queue it. Waits while the queue is full.
    pub fn write(&mut self, mut source: impl FnMut() -> (f32, f32)) -> Result<()> {
        // The converter ignores bits below its own, so use all sixteen.
        let raw = |x: f32| ((x * 32768.0).round() as i16).to_le();
        self.0.for_each(|i, q| {
            let (a, b) = source();
            // SAFETY: `for_each` promises two writable bytes at each.
            unsafe {
                i.write_unaligned(raw(a));
                q.write_unaligned(raw(b));
            }
        })?;
        // SAFETY: valid buffer, exclusively borrowed.
        let ret = unsafe { ffi::iio_buffer_push(self.0.raw.as_ptr()) };
        check(ret as i64, || format!("sending to {}", self.0.device.name))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_uris_are_errors() {
        for uri in ["", "nonsense:", "ip:\0"] {
            assert!(Context::open(uri, Duration::from_millis(100)).is_err());
        }
    }
}
