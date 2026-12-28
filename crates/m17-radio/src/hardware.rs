//! What `Pluto` uses of libiio. The tests put a pretended board behind it, see
//! `fake.rs`. Everything else passes straight through to the `iio` crate.

use iio::{Direction, Result};
use std::{
    fmt::Display,
    sync::atomic::AtomicU32,
    thread,
    time::{Duration, Instant},
};

pub trait Hardware {
    type Device<'a>: Device
    where
        Self: 'a;

    fn attr(&self, name: &str) -> Option<String>;
    fn device(&self, name: &str) -> Result<Self::Device<'_>>;
    /// How often this program has begun, and ended, to switch the board's
    /// transmitter off, through whichever connection.
    fn switched_off(&self) -> &[AtomicU32; 2];
    fn now(&self) -> Instant;
    fn sleep(&self, time: Duration);
}

pub trait Device: Sized {
    type Channel: Channel;
    type Input: Input<Device = Self>;
    type Output: Output<Device = Self>;

    fn channel(&self, id: &str, direction: Direction) -> Result<Self::Channel>;
    fn read_register(&self, address: u32) -> Result<u32>;
    fn write_register(&self, address: u32, value: u32) -> Result<()>;
    fn stream_iq(
        self,
        i: Self::Channel,
        q: Self::Channel,
        samples: usize,
        blocks: usize,
    ) -> Result<Self::Input>;
    fn output_iq(
        self,
        i: Self::Channel,
        q: Self::Channel,
        samples: usize,
        blocks: usize,
    ) -> Result<Self::Output>;
}

pub trait Channel {
    fn read_number(&self, attr: &str) -> Result<f64>;
    fn write(&self, attr: &str, value: impl Display) -> Result<()>;
}

pub trait Input {
    type Device;

    fn device(&self) -> &Self::Device;
    fn read(&mut self, sink: impl FnMut(f32, f32)) -> Result<()>;
}

pub trait Output {
    type Device;

    fn device(&self) -> &Self::Device;
    fn write(&mut self, source: impl FnMut() -> (f32, f32)) -> Result<()>;
    fn wait(&mut self, blocks: usize) -> Result<()>;
}

// In a path such as `iio::Channel::write`, the type's own function comes before
// the trait's.

impl Hardware for iio::Context {
    type Device<'a> = iio::Device<'a>;

    fn attr(&self, name: &str) -> Option<String> {
        iio::Context::attr(self, name)
    }
    fn device(&self, name: &str) -> Result<iio::Device<'_>> {
        iio::Context::device(self, name)
    }
    fn switched_off(&self) -> &[AtomicU32; 2] {
        static COUNT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
        &COUNT
    }
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&self, time: Duration) {
        thread::sleep(time);
    }
}

impl<'a> Device for iio::Device<'a> {
    type Channel = iio::Channel<'a>;
    type Input = iio::InputStream<'a>;
    type Output = iio::OutputStream<'a>;

    fn channel(&self, id: &str, direction: Direction) -> Result<Self::Channel> {
        iio::Device::channel(self, id, direction)
    }
    fn read_register(&self, address: u32) -> Result<u32> {
        iio::Device::read_register(self, address)
    }
    fn write_register(&self, address: u32, value: u32) -> Result<()> {
        iio::Device::write_register(self, address, value)
    }
    fn stream_iq(
        self,
        i: Self::Channel,
        q: Self::Channel,
        samples: usize,
        blocks: usize,
    ) -> Result<Self::Input> {
        iio::Device::stream_iq(self, i, q, samples, blocks)
    }
    fn output_iq(
        self,
        i: Self::Channel,
        q: Self::Channel,
        samples: usize,
        blocks: usize,
    ) -> Result<Self::Output> {
        iio::Device::output_iq(self, i, q, samples, blocks)
    }
}

impl Channel for iio::Channel<'_> {
    fn read_number(&self, attr: &str) -> Result<f64> {
        iio::Channel::read_number(self, attr)
    }
    fn write(&self, attr: &str, value: impl Display) -> Result<()> {
        iio::Channel::write(self, attr, value)
    }
}

impl<'a> Input for iio::InputStream<'a> {
    type Device = iio::Device<'a>;

    fn device(&self) -> &Self::Device {
        iio::InputStream::device(self)
    }
    fn read(&mut self, sink: impl FnMut(f32, f32)) -> Result<()> {
        iio::InputStream::read(self, sink)
    }
}

impl<'a> Output for iio::OutputStream<'a> {
    type Device = iio::Device<'a>;

    fn device(&self) -> &Self::Device {
        iio::OutputStream::device(self)
    }
    fn write(&mut self, source: impl FnMut() -> (f32, f32)) -> Result<()> {
        iio::OutputStream::write(self, source)
    }
    fn wait(&mut self, blocks: usize) -> Result<()> {
        iio::OutputStream::wait(self, blocks)
    }
}
