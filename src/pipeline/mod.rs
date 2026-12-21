// Copyright 2025 Sergey Golovin
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

pub mod channels;
#[cfg(feature = "defmt")]
pub mod defmt;
pub mod hex;
pub mod highlight;
pub mod lines;
pub mod log;
pub mod text;

/// Turns device bytes into text for the terminal.
pub trait Decoder {
    fn decode(&mut self, data: &[u8], out: &mut String);
    /// Emit what is held back; called when the device goes idle or disconnects.
    fn flush(&mut self, out: &mut String);
    /// Emit everything and end any partial line; called on exit and when the view changes.
    fn finish(&mut self, out: &mut String) {
        self.flush(out);
    }
    /// Terminal-only extras for the partial line, written after it; may move the cursor.
    fn preview(&self, _out: &mut String) {}
}

#[cfg(not(feature = "defmt"))]
pub type Firmware = std::convert::Infallible;
#[cfg(feature = "defmt")]
pub use defmt::Firmware;

pub fn decoder(hex: bool, firmware: Option<&'static Firmware>) -> Box<dyn Decoder> {
    if hex {
        Box::new(hex::Hex::default())
    } else {
        #[cfg(feature = "defmt")]
        if let Some(firmware) = firmware {
            return Box::new(defmt::Defmt::new(firmware));
        }
        #[cfg(not(feature = "defmt"))]
        let _ = firmware;
        Box::new(text::Text::default())
    }
}
