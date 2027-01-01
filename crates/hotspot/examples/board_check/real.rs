//! The board itself, as Linux shows it.

use super::{
    board::{Board, Closed, Input, Output, Stream},
    silence::Silence,
};
use gpiocdev::{
    Request, find_named_line,
    line::{EdgeDetection, Value},
};
use hotspot::txguard::open_port;
use m17_phy::Complex32;
use m17_radio::hat::{Playback, RESET_LINE, SOUND_IN, Samples, Wires, reset_unused};
use std::{
    env,
    fs::read_to_string,
    io::{self, Read},
    path::Path,
};

const PROGRAM: &str = "board_check";

#[derive(Default)]
pub struct Real {
    spi_hz: Option<u32>,
}

impl Board for Real {
    type Bus = Wires;
    type Stream = Recording;

    fn root(&self) -> &Path {
        Path::new("/")
    }

    fn open(&mut self) -> Result<Wires, Closed> {
        if !self.has_line(RESET_LINE) {
            // SPI can be tried all the same.
            let wires = Wires::beside().map_err(|e| Closed::Missing(e.to_string()))?;
            self.spi_hz = wires.spi_hz();
            return Ok(wires);
        }
        let wires = Wires::open().map_err(|e| {
            let why = e.to_string();
            // Whoever has the reset pin uses the board.
            if why.starts_with(RESET_LINE) {
                Closed::Busy(why)
            } else {
                // Without SPI this is all that switches its transmitter off.
                let _ = reset_unused();
                Closed::Missing(why)
            }
        })?;
        self.spi_hz = wires.spi_hz();
        Ok(wires)
    }

    fn has_program(&self, name: &str) -> bool {
        let path = env::var_os("PATH").unwrap_or_default();
        env::split_paths(&path).any(|folder| folder.join(name).is_file())
    }

    fn spi_hz(&self) -> Option<u32> {
        self.spi_hz
    }

    fn has_line(&self, name: &str) -> bool {
        find_named_line(name).is_some()
    }

    fn input(&self, name: &str) -> io::Result<Option<Box<dyn Input>>> {
        let Some(line) = find_named_line(name) else {
            return Ok(None);
        };
        let request = |edges| {
            let mut request = Request::builder();
            request.with_consumer(PROGRAM).with_found_line(&line);
            request.as_input();
            request.with_edge_detection(edges);
            request.request()
        };
        // Not every pin can tell when it changes.
        let (request, edges) = match request(Some(EdgeDetection::RisingEdge)) {
            Ok(request) => (request, true),
            Err(_) => (request(None).map_err(io::Error::other)?, false),
        };
        Ok(Some(Box::new(Watched {
            request,
            offset: line.info.offset,
            edges,
        })))
    }

    fn output(&self, name: &str) -> io::Result<Option<Box<dyn Output>>> {
        let Some(line) = find_named_line(name) else {
            return Ok(None);
        };
        let request = Request::builder()
            .with_consumer(PROGRAM)
            .with_found_line(&line)
            .as_output(Value::Inactive)
            .request()
            .map_err(io::Error::other)?;
        Ok(Some(Box::new(Driven {
            request,
            offset: line.info.offset,
        })))
    }

    fn record(&mut self) -> io::Result<Recording> {
        Samples::start().map(Recording)
    }

    fn play(&mut self) -> io::Result<Silence> {
        Playback::start().map(Silence::new)
    }

    fn guard(&mut self, port: &str) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(open_port(port)?))
    }
}

struct Watched {
    request: Request,
    offset: u32,
    edges: bool,
}

impl Input for Watched {
    fn level(&mut self) -> io::Result<bool> {
        let value = self.request.value(self.offset).map_err(io::Error::other)?;
        Ok(value == Value::Active)
    }

    fn was_high(&mut self) -> io::Result<bool> {
        let mut high = self.level()?;
        while self.edges && self.request.has_edge_event().map_err(io::Error::other)? {
            self.request.read_edge_event().map_err(io::Error::other)?;
            high = true;
        }
        Ok(high)
    }
}

struct Driven {
    request: Request,
    offset: u32,
}

impl Output for Driven {
    fn set(&mut self, high: bool) -> io::Result<()> {
        let value = if high { Value::Active } else { Value::Inactive };
        let set = self.request.set_value(self.offset, value);
        set.map(|_| ()).map_err(io::Error::other)
    }

    fn level(&mut self) -> io::Result<bool> {
        let value = self.request.value(self.offset).map_err(io::Error::other)?;
        Ok(value == Value::Active)
    }
}

impl Drop for Driven {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

pub struct Recording(Samples);

impl Stream for Recording {
    fn read(&mut self, iq: &mut Vec<Complex32>) -> io::Result<()> {
        self.0.read(iq)
    }

    fn measured(&mut self) -> Option<f64> {
        self.0.measured()
    }

    fn unmeasured(&self) -> Option<String> {
        self.0.unmeasured()
    }

    fn overflowed(&self) -> bool {
        self.0.overflowed()
    }

    fn position(&mut self) -> Option<u64> {
        let status = read_to_string(Path::new(SOUND_IN).join("status")).ok()?;
        let mut lines = status.lines().filter_map(|line| line.split_once(':'));
        let (_, count) = lines.find(|(name, _)| name.trim() == "hw_ptr")?;
        count.trim().parse().ok()
    }
}
