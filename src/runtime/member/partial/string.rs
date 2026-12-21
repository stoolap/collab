// Copyright 2026 Stoolap Contributors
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

#[derive(Default)]
pub(super) struct Decoder {
    state: State,
    high: Option<u16>,
}

#[derive(Default)]
enum State {
    #[default]
    Raw,
    Escape,
    Hex(u16, u8),
}

impl Decoder {
    /// Decodes a JSON string one byte at a time, until its closing quote.
    /// Input pieces are UTF-8; only escapes can split a character.
    pub(super) fn byte(&mut self, byte: u8, mut emit: impl FnMut(u8)) -> bool {
        match std::mem::take(&mut self.state) {
            State::Raw => self.raw(byte, emit),
            State::Escape if byte == b'u' => {
                self.state = State::Hex(0, 0);
                false
            }
            State::Escape => {
                self.flush_high(&mut emit);
                match byte {
                    b'"' | b'\\' | b'/' => emit(byte),
                    b'b' => emit(8),
                    b'f' => emit(12),
                    b'n' => emit(b'\n'),
                    b'r' => emit(b'\r'),
                    b't' => emit(b'\t'),
                    _ => scalar(char::REPLACEMENT_CHARACTER, &mut emit),
                }
                false
            }
            State::Hex(value, digits) => {
                let Some(digit) = char::from(byte).to_digit(16) else {
                    self.flush_high(&mut emit);
                    scalar(char::REPLACEMENT_CHARACTER, &mut emit);
                    return self.raw(byte, emit);
                };
                let value = (value << 4) | digit as u16;
                if digits == 3 {
                    self.unit(value, emit);
                } else {
                    self.state = State::Hex(value, digits + 1);
                }
                false
            }
        }
    }

    fn raw(&mut self, byte: u8, mut emit: impl FnMut(u8)) -> bool {
        if byte == b'\\' {
            self.state = State::Escape;
            return false;
        }
        self.flush_high(&mut emit);
        if byte == b'"' {
            return true;
        }
        emit(byte);
        false
    }

    fn flush_high(&mut self, emit: &mut impl FnMut(u8)) {
        if self.high.take().is_some() {
            scalar(char::REPLACEMENT_CHARACTER, emit);
        }
    }

    fn unit(&mut self, value: u16, mut emit: impl FnMut(u8)) {
        if let Some(high) = self.high.take() {
            if (0xdc00..=0xdfff).contains(&value) {
                let value = 0x10000 + (u32::from(high - 0xd800) << 10) + u32::from(value - 0xdc00);
                scalar(char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER), &mut emit);
                return;
            }
            scalar(char::REPLACEMENT_CHARACTER, &mut emit);
        }
        if (0xd800..=0xdbff).contains(&value) {
            self.high = Some(value);
        } else {
            scalar(char::from_u32(u32::from(value)).unwrap_or(char::REPLACEMENT_CHARACTER), &mut emit);
        }
    }
}

fn scalar(c: char, emit: &mut impl FnMut(u8)) {
    c.encode_utf8(&mut [0; 4]).bytes().for_each(emit);
}
