//! Safe wrapper around the parts of libiio 1.x the radio needs.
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

use std::ffi::{CStr, CString, c_int};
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
        f.write_str(&self.what)?;
        // From `invalid`, where the text says it all.
        if self.source.kind() == io::ErrorKind::InvalidData && self.source.raw_os_error().is_none()
        {
            return Ok(());
        }
        write!(f, ": {}", self.source)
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

/// Some libiio functions return a pointer or, on failure, a negative errno in
/// its place. This is `iio_err` from iio.h, which is not in the library.
fn check_pointer<T>(ptr: *mut T, what: impl FnOnce() -> String) -> Result<NonNull<T>> {
    let value = ptr as isize;
    if (-4095..0).contains(&value) {
        check(value as i64, what)?;
    }
    NonNull::new(ptr).ok_or_else(|| missing("a result from libiio"))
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

/// The number in the text of an attribute, ignoring a unit such as the `dB` in
/// `-10.000000 dB`.
pub fn number(text: &str, name: impl FnOnce() -> String) -> Result<f64> {
    text.split_whitespace()
        .next()
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| Error::invalid(format!("{} is {text:?}", name())))
}

fn c_string(s: &str) -> Result<CString> {
    CString::new(s).map_err(|e| error(format!("{s:?}"), e.into()))
}

/// An attribute of a device or a channel. It lives as long as the context.
struct Attr<'a> {
    raw: NonNull<ffi::iio_attr>,
    name: String,
    _context: PhantomData<&'a Context>,
}

impl Attr<'_> {
    /// `found` is what libiio has under this name in a context that `'a` borrows.
    fn new(found: *const ffi::iio_attr, owner: &str, attr: &str) -> Result<Self> {
        let name = format!("{owner}/{attr}");
        Ok(Attr {
            raw: NonNull::new(found.cast_mut()).ok_or_else(|| missing(name.clone()))?,
            name,
            _context: PhantomData,
        })
    }

    fn read(&self) -> Result<String> {
        let mut buf = [0u8; 4096];
        // SAFETY: valid attribute; the length matches the buffer.
        let ret = unsafe {
            ffi::iio_attr_read_raw(self.raw.as_ptr(), buf.as_mut_ptr().cast(), buf.len())
        };
        let n = check(ret as i64, || format!("reading {}", self.name))?;
        let text = &buf[..n.min(buf.len())];
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        Ok(String::from_utf8_lossy(&text[..end]).trim().into())
    }

    fn write(&self, value: impl fmt::Display) -> Result<()> {
        let value = value.to_string();
        let c_value = c_string(&value)?;
        // SAFETY: valid attribute and NUL-terminated string.
        let ret = unsafe { ffi::iio_attr_write_string(self.raw.as_ptr(), c_value.as_ptr()) };
        check(ret as i64, || format!("setting {} to {value}", self.name))?;
        Ok(())
    }
}

pub struct Context(NonNull<ffi::iio_context>);

impl Context {
    /// Connect to a URI such as `ip:192.168.2.1` or `usb:`.
    pub fn open(uri: &str, timeout: Duration) -> Result<Self> {
        let c_uri = c_string(uri)?;
        // SAFETY: all zeros is valid, and means the defaults.
        let mut params: ffi::iio_context_params = unsafe { std::mem::zeroed() };
        params.timeout_ms = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        // Errors are returned, and libiio would print them as well.
        params.log_level = ffi::iio_log_level_LEVEL_NOLOG;
        // SAFETY: both pointers are valid, and libiio copies what it needs.
        let raw = unsafe { ffi::iio_create_context(&params, c_uri.as_ptr()) };
        check_pointer(raw, || format!("connecting to {uri}")).map(Context)
    }

    /// Context attribute such as `fw_version`.
    pub fn attr(&self, name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        // SAFETY: valid context and string. The results are NULL or owned by the
        // context, and the string is copied before returning.
        unsafe {
            let attr = ffi::iio_context_find_attr(self.0.as_ptr(), name.as_ptr());
            if attr.is_null() {
                return None;
            }
            let p = ffi::iio_attr_get_static_value(attr);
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

    fn attr(&self, name: &str) -> Result<Attr<'a>> {
        let c_name = c_string(name)?;
        // SAFETY: valid device and string.
        let attr = unsafe { ffi::iio_device_find_attr(self.raw.as_ptr(), c_name.as_ptr()) };
        Attr::new(attr, &self.name, name)
    }

    /// An attribute of the device itself, not of a channel.
    pub fn read(&self, attr: &str) -> Result<String> {
        self.attr(attr)?.read()
    }

    pub fn write(&self, attr: &str, value: impl fmt::Display) -> Result<()> {
        self.attr(attr)?.write(value)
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
        blocks: usize,
    ) -> Result<InputStream<'a>> {
        let mut buffer = IqBuffer::new(self, i, q, samples, blocks)?;
        for _ in 0..blocks {
            buffer.queue()?;
        }
        Ok(InputStream(buffer))
    }

    /// Start streaming to exactly the `i` and `q` channels. Nothing goes out
    /// before the first `write`.
    pub fn output_iq(
        self,
        i: Channel<'a>,
        q: Channel<'a>,
        samples: usize,
        blocks: usize,
    ) -> Result<OutputStream<'a>> {
        IqBuffer::new(self, i, q, samples, blocks).map(OutputStream)
    }
}

pub struct Channel<'a> {
    raw: NonNull<ffi::iio_channel>,
    name: String,
    _context: PhantomData<&'a Context>,
}

impl<'a> Channel<'a> {
    fn attr(&self, name: &str) -> Result<Attr<'a>> {
        let c_name = c_string(name)?;
        // SAFETY: valid channel and string.
        let attr = unsafe { ffi::iio_channel_find_attr(self.raw.as_ptr(), c_name.as_ptr()) };
        Attr::new(attr, &self.name, name)
    }

    pub fn read(&self, attr: &str) -> Result<String> {
        self.attr(attr)?.read()
    }

    pub fn read_number(&self, attr: &str) -> Result<f64> {
        number(&self.read(attr)?, || format!("{}/{attr}", self.name))
    }

    pub fn write(&self, attr: &str, value: impl fmt::Display) -> Result<()> {
        self.attr(attr)?.write(value)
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

/// A ring of blocks with one I and one Q channel.
///
/// The device works through the queued blocks in order. Over a network, libiio
/// passes them on one by one, so blocks wait on this side of the connection too.
struct IqBuffer<'a> {
    raw: NonNull<ffi::iio_buffer_stream>,
    blocks: Vec<NonNull<ffi::iio_block>>,
    /// The next block to fill or empty. The oldest one, if all are queued.
    next: usize,
    /// How many blocks are queued, ending with the one before `next`.
    queued: usize,
    started: bool,
    /// Bytes from one sample to the next.
    step: usize,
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
        blocks: usize,
    ) -> Result<Self> {
        let scale = i.scale()?;
        if q.scale()? != scale {
            return Err(missing("matching I and Q formats"));
        }
        let d = device.raw.as_ptr();
        let what = || format!("creating a buffer on {}", device.name);
        // SAFETY: valid device, and both channels belong to its live context.
        // The mask is freed after its last use, and opening copies it.
        let raw = unsafe {
            let buffer = NonNull::new(ffi::iio_device_get_buffer(d, 0))
                .ok_or_else(|| missing(format!("buffer of {}", device.name)))?;
            let mask = ffi::iio_create_channels_mask(ffi::iio_device_get_channels_count(d));
            let mask = check_pointer(mask, what)?.as_ptr();
            ffi::iio_channel_enable(i.raw.as_ptr(), mask);
            ffi::iio_channel_enable(q.raw.as_ptr(), mask);
            let raw = ffi::iio_buffer_open(buffer.as_ptr(), mask);
            ffi::iio_channels_mask_destroy(mask);
            check_pointer(raw, what)?
        };
        // Constructed first, so that an error below still closes it.
        let mut buffer = IqBuffer {
            raw,
            blocks: Vec::with_capacity(blocks),
            next: 0,
            queued: 0,
            started: false,
            step: 0,
            device,
            i,
            q,
            scale,
        };
        let what = || format!("creating a buffer on {}", buffer.device.name);
        // SAFETY: valid stream and device. The stream owns this mask, which has
        // any channel the device enabled besides ours.
        let step = unsafe {
            let mask = ffi::iio_buffer_stream_get_channels_mask(raw.as_ptr());
            ffi::iio_device_get_sample_size(d, mask)
        };
        let step = check(step as i64, what)?;
        if step == 0 || samples == 0 || blocks == 0 {
            return Err(Error::invalid("buffer layout"));
        }
        for _ in 0..blocks {
            // SAFETY: valid stream, which outlives its blocks.
            let block =
                unsafe { ffi::iio_buffer_stream_create_block(raw.as_ptr(), samples * step) };
            buffer.blocks.push(check_pointer(block, what)?);
        }
        buffer.step = step;
        Ok(buffer)
    }

    /// Wait until the device is done with the oldest queued block.
    fn wait(&mut self) -> Result<()> {
        if self.queued == 0 {
            return Err(Error::invalid("waiting for a block that is not queued"));
        }
        let oldest = (self.next + self.blocks.len() - self.queued) % self.blocks.len();
        // SAFETY: valid block of this stream.
        let ret = unsafe { ffi::iio_block_dequeue(self.blocks[oldest].as_ptr(), false) };
        check(ret.into(), || {
            format!("streaming with {}", self.device.name)
        })?;
        self.queued -= 1;
        Ok(())
    }

    /// Give block `next` to the device.
    fn queue(&mut self) -> Result<()> {
        let what = || format!("streaming with {}", self.device.name);
        // SAFETY: valid block of this stream, and 0 stands for all of it.
        let ret = unsafe { ffi::iio_block_enqueue(self.blocks[self.next].as_ptr(), 0, false) };
        check(ret.into(), what)?;
        self.next = (self.next + 1) % self.blocks.len();
        self.queued += 1;
        if !self.started {
            // SAFETY: valid stream with blocks.
            let ret = unsafe { ffi::iio_buffer_stream_start(self.raw.as_ptr()) };
            check(ret.into(), what)?;
            self.started = true;
        }
        Ok(())
    }

    /// Visit the place of each (I, Q) pair in block `next`. Both pointers are
    /// good for two bytes, and may be unaligned.
    fn for_each(&mut self, mut visit: impl FnMut(*mut i16, *mut i16)) {
        assert!(self.queued < self.blocks.len());
        let block = self.blocks[self.next].as_ptr();
        // SAFETY: valid block, exclusively borrowed and not queued, and both
        // channels belong to its device. The pointers stay valid until the
        // block is destroyed.
        let (mut i, mut q, end) = unsafe {
            (
                ffi::iio_block_first(block, self.i.raw.as_ptr()) as *mut u8,
                ffi::iio_block_first(block, self.q.raw.as_ptr()) as *mut u8,
                ffi::iio_block_end(block) as usize,
            )
        };
        while (i as usize).max(q as usize) + 2 <= end {
            visit(i.cast(), q.cast());
            i = i.wrapping_add(self.step);
            q = q.wrapping_add(self.step);
        }
    }
}

impl Drop for IqBuffer<'_> {
    fn drop(&mut self) {
        // The newest first, which takes them back before their turn comes.
        self.blocks.rotate_left(self.next);
        // SAFETY: all owned, not used again, and the context is still borrowed.
        // The blocks have to go before their stream.
        unsafe {
            for block in self.blocks.iter().rev() {
                ffi::iio_block_destroy(block.as_ptr());
            }
            if self.started {
                ffi::iio_buffer_stream_stop(self.raw.as_ptr());
            }
            ffi::iio_buffer_close(self.raw.as_ptr());
        }
    }
}

pub struct InputStream<'a>(IqBuffer<'a>);

impl<'a> InputStream<'a> {
    pub fn device(&self) -> &Device<'a> {
        &self.0.device
    }

    /// Wait for the next block and pass each (I, Q) pair to `sink`.
    pub fn read(&mut self, mut sink: impl FnMut(f32, f32)) -> Result<()> {
        self.0.wait()?;
        let scale = self.0.scale;
        self.0.for_each(|i, q| {
            // SAFETY: `for_each` promises two readable bytes at each.
            let (a, b) = unsafe { (i.read_unaligned(), q.read_unaligned()) };
            sink(
                f32::from(i16::from_le(a)) * scale,
                f32::from(i16::from_le(b)) * scale,
            );
        });
        self.0.queue()
    }
}

/// Over a network, a block counts as taken when the device has it, which may
/// still have up to `REMOTE_BLOCKS` to send. On the device itself it counts as
/// taken when it has been sent.
pub struct OutputStream<'a>(IqBuffer<'a>);

/// What the server of libiio 0.x queues on the device. 1.x cannot change it.
pub const REMOTE_BLOCKS: usize = 4;

impl<'a> OutputStream<'a> {
    pub fn device(&self) -> &Device<'a> {
        &self.0.device
    }

    /// Fill a block with (I, Q) pairs from `source`, clipped to full scale
    /// 1.0, and queue it. Waits while the queue is full.
    pub fn write(&mut self, mut source: impl FnMut() -> (f32, f32)) -> Result<()> {
        // The converter ignores bits below its own, so use all sixteen.
        let raw = |x: f32| ((x * 32768.0).round() as i16).to_le();
        if self.0.queued == self.0.blocks.len() {
            self.0.wait()?;
        }
        self.0.for_each(|i, q| {
            let (a, b) = source();
            // SAFETY: `for_each` promises two writable bytes at each.
            unsafe {
                i.write_unaligned(raw(a));
                q.write_unaligned(raw(b));
            }
        });
        self.0.queue()
    }

    /// Wait until the device has taken all but the newest `blocks`.
    pub fn wait(&mut self, blocks: usize) -> Result<()> {
        while self.0.queued > blocks {
            self.0.wait()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_says_only_what_is_known() {
        assert_eq!(Error::invalid("no such thing").to_string(), "no such thing");
        let refused = error("gain", io::ErrorKind::PermissionDenied.into());
        assert_eq!(refused.to_string(), "gain: permission denied");
    }

    #[test]
    fn bad_uris_are_errors() {
        for uri in ["", "nonsense:", "ip:\0"] {
            assert!(Context::open(uri, Duration::from_millis(100)).is_err());
        }
    }
}
