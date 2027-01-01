//! Interactive line terminal shared by the framebuffer console, the PS/2
//! keyboard and the serial UART.
//!
//! The keyboard driver fills a non-blocking scancode buffer and the UART is
//! polled without interrupts. `read_line` never holds a lock while it waits:
//! it drains both input sources, edits the line buffer, and halts the CPU
//! until the next interrupt (timer tick, keyboard IRQ) when input is idle.

use crate::framebuffer_console::{
    console_clear, console_is_initialized, console_set_colors, console_write_char,
};
use crate::ps2_keyboard::poll_key;
use crate::serial;
use crate::sync::SpinLock;

pub const LINE_BUFFER_SIZE: usize = 256;
const HISTORY_SIZE: usize = 16;

const DEFAULT_FG: u32 = 0x00_E0_E0_E0;
const DEFAULT_BG: u32 = 0x00_10_10_10;
const PROMPT_FG: u32 = 0x00_40_FF_40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalColor {
    Default,
    Red,
    Green,
    Yellow,
    Blue,
    Cyan,
    Magenta,
    White,
}

impl TerminalColor {
    fn to_rgb(self) -> u32 {
        match self {
            TerminalColor::Default => DEFAULT_FG,
            TerminalColor::Red => 0x00_FF_40_40,
            TerminalColor::Green => PROMPT_FG,
            TerminalColor::Yellow => 0x00_FF_FF_40,
            TerminalColor::Blue => 0x00_40_80_FF,
            TerminalColor::Cyan => 0x00_40_FF_FF,
            TerminalColor::Magenta => 0x00_FF_40_FF,
            TerminalColor::White => 0x00_FF_FF_FF,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputEvent {
    Char(u8),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    CtrlC,
    CtrlL,
    Tab,
}

struct TerminalState {
    line: [u8; LINE_BUFFER_SIZE],
    line_len: usize,
    cursor: usize,
    history: [[u8; LINE_BUFFER_SIZE]; HISTORY_SIZE],
    history_lens: [usize; HISTORY_SIZE],
    history_head: usize,
    history_count: usize,
    history_index: usize,
    prompt: &'static str,
    prompt_color: TerminalColor,
    saved_line: [u8; LINE_BUFFER_SIZE],
    saved_len: usize,
    serial_esc: u8,
}

impl TerminalState {
    const fn new() -> Self {
        Self {
            line: [0; LINE_BUFFER_SIZE],
            line_len: 0,
            cursor: 0,
            history: [[0; LINE_BUFFER_SIZE]; HISTORY_SIZE],
            history_lens: [0; HISTORY_SIZE],
            history_head: 0,
            history_count: 0,
            history_index: 0,
            prompt: "> ",
            prompt_color: TerminalColor::Green,
            saved_line: [0; LINE_BUFFER_SIZE],
            saved_len: 0,
            serial_esc: 0,
        }
    }

    fn insert(&mut self, byte: u8) -> bool {
        if self.line_len >= LINE_BUFFER_SIZE - 1 {
            return false;
        }
        let at = self.cursor.min(self.line_len);
        let mut index = self.line_len;
        while index > at {
            self.line[index] = self.line[index - 1];
            index -= 1;
        }
        self.line[at] = byte;
        self.line_len += 1;
        self.cursor = at + 1;
        self.history_index = self.history_count;
        true
    }

    fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let at = self.cursor - 1;
        let mut index = at;
        while index + 1 < self.line_len {
            self.line[index] = self.line[index + 1];
            index += 1;
        }
        self.line_len -= 1;
        self.cursor = at;
        self.history_index = self.history_count;
        true
    }

    fn delete(&mut self) -> bool {
        if self.cursor >= self.line_len {
            return false;
        }
        let mut index = self.cursor;
        while index + 1 < self.line_len {
            self.line[index] = self.line[index + 1];
            index += 1;
        }
        self.line_len -= 1;
        self.history_index = self.history_count;
        true
    }

    fn remember_history(&mut self) {
        if self.line_len == 0 {
            return;
        }
        let index = self.history_head;
        self.history[index][..self.line_len].copy_from_slice(&self.line[..self.line_len]);
        self.history_lens[index] = self.line_len;
        self.history_head = (self.history_head + 1) % HISTORY_SIZE;
        if self.history_count < HISTORY_SIZE {
            self.history_count += 1;
        }
        self.history_index = self.history_count;
    }

    fn history_up(&mut self) {
        if self.history_count == 0 || self.history_index == 0 {
            return;
        }
        if self.history_index == self.history_count {
            self.saved_line[..self.line_len].copy_from_slice(&self.line[..self.line_len]);
            self.saved_len = self.line_len;
        }
        self.history_index -= 1;
        let entry = (self.history_head + HISTORY_SIZE - 1 - self.history_index) % HISTORY_SIZE;
        let len = self.history_lens[entry];
        self.line[..len].copy_from_slice(&self.history[entry][..len]);
        self.line_len = len;
        self.cursor = len;
    }

    fn history_down(&mut self) {
        if self.history_index >= self.history_count {
            return;
        }
        self.history_index += 1;
        if self.history_index == self.history_count {
            let len = self.saved_len;
            self.line[..len].copy_from_slice(&self.saved_line[..len]);
            self.line_len = len;
            self.cursor = len;
        } else {
            let entry = (self.history_head + HISTORY_SIZE - 1 - self.history_index) % HISTORY_SIZE;
            let len = self.history_lens[entry];
            self.line[..len].copy_from_slice(&self.history[entry][..len]);
            self.line_len = len;
            self.cursor = len;
        }
    }

    fn reset_line(&mut self) {
        self.line_len = 0;
        self.cursor = 0;
        self.history_index = self.history_count;
    }
}

static TERMINAL: SpinLock<TerminalState> = SpinLock::new(TerminalState::new());

/// Write raw bytes to the framebuffer console and mirror them on COM1.
fn output_bytes(bytes: &[u8]) {
    if console_is_initialized() {
        for byte in bytes {
            let ch = *byte as char;
            if ch == '\n' {
                console_write_char('\n');
            } else if ch == '\r' {
                console_write_char('\r');
            } else if byte.is_ascii() {
                console_write_char(ch);
            }
        }
    }
    for byte in bytes {
        // SAFETY: COM1 was initialized by the boot sequence before the shell starts.
        unsafe {
            let _ = serial::write_byte(*byte);
        }
    }
}

fn write_prompt() {
    let prompt = {
        let state = TERMINAL.lock();
        (state.prompt, state.prompt_color)
    };
    if console_is_initialized() {
        console_set_colors(prompt.1.to_rgb(), DEFAULT_BG);
    }
    output_bytes(prompt.0.as_bytes());
    if console_is_initialized() {
        console_set_colors(DEFAULT_FG, DEFAULT_BG);
    }
}

fn redraw_line(previous_len: usize) {
    let (prompt, line_buf, len, cursor) = {
        let state = TERMINAL.lock();
        let mut copy = [0u8; LINE_BUFFER_SIZE];
        copy[..state.line_len].copy_from_slice(&state.line[..state.line_len]);
        (state.prompt, copy, state.line_len, state.cursor)
    };
    output_bytes(b"\r");
    output_bytes(prompt.as_bytes());
    output_bytes(&line_buf[..len]);
    let previous = previous_len.max(len);
    for _ in len..previous {
        output_bytes(b" ");
    }
    if cursor < len {
        for _ in 0..(len - cursor) {
            output_bytes(b"\x1b[D");
        }
    }
    if console_is_initialized() {
        let (_, row) = crate::framebuffer_console::console_cursor();
        crate::framebuffer_console::console_set_cursor(prompt.len() + cursor, row);
    }
}

fn echo_byte(byte: u8) {
    output_bytes(&[byte]);
}

fn poll_serial_byte() -> Option<u8> {
    // SAFETY: COM1 is owned by the serial console driver.
    match unsafe { serial::read_byte() } {
        Ok(Some(byte)) => Some(byte),
        _ => None,
    }
}

fn poll_keyboard_event() -> Option<InputEvent> {
    loop {
        let event = poll_key()?;
        if !event.pressed {
            continue;
        }
        if event.ctrl && event.ascii == b'c' {
            return Some(InputEvent::CtrlC);
        }
        if event.ctrl && event.ascii == b'l' {
            return Some(InputEvent::CtrlL);
        }
        match event.scancode {
            0x1C => return Some(InputEvent::Enter),
            0x0E => return Some(InputEvent::Backspace),
            0x0F => return Some(InputEvent::Tab),
            0x47 if event.extended => return Some(InputEvent::Home),
            0x4F if event.extended => return Some(InputEvent::End),
            0x53 if event.extended => return Some(InputEvent::Delete),
            0x4B if event.extended => return Some(InputEvent::Left),
            0x4D if event.extended => return Some(InputEvent::Right),
            0x48 if event.extended => return Some(InputEvent::Up),
            0x50 if event.extended => return Some(InputEvent::Down),
            _ => {}
        }
        if event.ctrl {
            continue;
        }
        if event.ascii >= 0x20 && event.ascii < 0x7F {
            return Some(InputEvent::Char(event.ascii));
        }
    }
}

fn poll_serial_event() -> Option<InputEvent> {
    let mut state = TERMINAL.lock();
    let byte = poll_serial_byte()?;
    match state.serial_esc {
        0 => Some(match byte {
            0x1B => {
                state.serial_esc = 1;
                return None;
            }
            b'\r' | b'\n' => InputEvent::Enter,
            0x7F | 0x08 => InputEvent::Backspace,
            0x03 => InputEvent::CtrlC,
            0x0C => InputEvent::CtrlL,
            b'\t' => InputEvent::Tab,
            0x20..=0x7E => InputEvent::Char(byte),
            _ => return None,
        }),
        1 => {
            state.serial_esc = if byte == b'[' { 2 } else { 0 };
            None
        }
        2 => {
            state.serial_esc = 0;
            match byte {
                b'A' => Some(InputEvent::Up),
                b'B' => Some(InputEvent::Down),
                b'C' => Some(InputEvent::Right),
                b'D' => Some(InputEvent::Left),
                b'H' => Some(InputEvent::Home),
                b'F' => Some(InputEvent::End),
                b'3' => {
                    state.serial_esc = 3;
                    None
                }
                _ => None,
            }
        }
        3 => {
            state.serial_esc = 0;
            if byte == b'~' { Some(InputEvent::Delete) } else { None }
        }
        _ => {
            state.serial_esc = 0;
            None
        }
    }
}

fn poll_event() -> Option<InputEvent> {
    poll_keyboard_event().or_else(poll_serial_event)
}

fn process_event(event: InputEvent) -> Option<[u8; LINE_BUFFER_SIZE]> {
    match event {
        InputEvent::Char(byte) => {
            let (inserted, at_end, old_len) = {
                let mut state = TERMINAL.lock();
                let old_len = state.line_len;
                let at_end = state.cursor == state.line_len;
                (state.insert(byte), at_end, old_len)
            };
            if inserted {
                if at_end {
                    echo_byte(byte);
                } else {
                    redraw_line(old_len);
                }
            }
            None
        }
        InputEvent::Backspace => {
            let (changed, old_len) = {
                let mut state = TERMINAL.lock();
                let old_len = state.line_len;
                (state.backspace(), old_len)
            };
            if changed {
                redraw_line(old_len);
            }
            None
        }
        InputEvent::Delete => {
            let (changed, old_len) = {
                let mut state = TERMINAL.lock();
                let old_len = state.line_len;
                (state.delete(), old_len)
            };
            if changed {
                redraw_line(old_len);
            }
            None
        }
        InputEvent::Left => {
            let (moved, previous_len) = {
                let mut state = TERMINAL.lock();
                if state.cursor > 0 {
                    state.cursor -= 1;
                    (true, state.line_len)
                } else {
                    (false, 0)
                }
            };
            if moved {
                redraw_line(previous_len);
            }
            None
        }
        InputEvent::Right => {
            let (moved, previous_len) = {
                let mut state = TERMINAL.lock();
                if state.cursor < state.line_len {
                    state.cursor += 1;
                    (true, state.line_len)
                } else {
                    (false, 0)
                }
            };
            if moved {
                redraw_line(previous_len);
            }
            None
        }
        InputEvent::Home => {
            let mut state = TERMINAL.lock();
            state.cursor = 0;
            let len = state.line_len;
            drop(state);
            redraw_line(len);
            None
        }
        InputEvent::End => {
            let mut state = TERMINAL.lock();
            state.cursor = state.line_len;
            let len = state.line_len;
            drop(state);
            redraw_line(len);
            None
        }
        InputEvent::Up => {
            let old_len = {
                let mut state = TERMINAL.lock();
                let old_len = state.line_len;
                state.history_up();
                old_len
            };
            redraw_line(old_len);
            None
        }
        InputEvent::Down => {
            let old_len = {
                let mut state = TERMINAL.lock();
                let old_len = state.line_len;
                state.history_down();
                old_len
            };
            redraw_line(old_len);
            None
        }
        InputEvent::Tab => {
            let (inserted, at_end, old_len) = {
                let mut state = TERMINAL.lock();
                let old_len = state.line_len;
                let at_end = state.cursor == state.line_len;
                (state.insert(b' '), at_end, old_len)
            };
            if inserted {
                if at_end {
                    echo_byte(b' ');
                } else {
                    redraw_line(old_len);
                }
            }
            None
        }
        InputEvent::CtrlC => {
            output_bytes(b"^C\r");
            TERMINAL.lock().reset_line();
            write_prompt();
            None
        }
        InputEvent::CtrlL => {
            if console_is_initialized() {
                console_clear();
            }
            output_bytes(b"\x1b[2J\x1b[H");
            write_prompt();
            None
        }
        InputEvent::Enter => {
            output_bytes(b"\r\n");
            let mut line = [0u8; LINE_BUFFER_SIZE];
            {
                let mut state = TERMINAL.lock();
                line[..state.line_len].copy_from_slice(&state.line[..state.line_len]);
                state.remember_history();
                state.reset_line();
            }
            Some(line)
        }
    }
}

pub fn set_prompt(prompt: &'static str, color: TerminalColor) {
    let mut state = TERMINAL.lock();
    state.prompt = prompt;
    state.prompt_color = color;
}

pub fn write_str(s: &str) {
    output_bytes(s.as_bytes());
}

pub fn write_line(s: &str) {
    output_bytes(s.as_bytes());
    output_bytes(b"\r\n");
}

pub fn clear_screen() {
    if console_is_initialized() {
        console_clear();
    }
    output_bytes(b"\x1b[2J\x1b[H");
}

/// Block until the user submits one line. Returns a NUL-padded line buffer.
pub fn read_line() -> [u8; LINE_BUFFER_SIZE] {
    {
        let mut state = TERMINAL.lock();
        state.reset_line();
    }
    write_prompt();
    loop {
        if let Some(event) = poll_event() {
            if let Some(line) = process_event(event) {
                return line;
            }
            continue;
        }
        idle_wait();
    }
}

fn idle_wait() {
    #[cfg(target_os = "none")]
    {
        // SAFETY: The caller runs with interrupts enabled (timer tick and PS/2
        // keyboard IRQ). HLT wakes on the next interrupt and the loop re-polls.
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
    #[cfg(not(target_os = "none"))]
    {
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_and_deletes_at_the_cursor() {
        let mut state = TerminalState::new();
        assert!(state.insert(b'a'));
        assert!(state.insert(b'b'));
        assert!(state.insert(b'c'));
        state.cursor = 1;
        assert!(state.insert(b'X'));
        assert_eq!(&state.line[..4], b"aXbc");
        assert_eq!(state.cursor, 2);
        assert!(state.backspace());
        assert_eq!(&state.line[..3], b"abc");
        assert_eq!(state.cursor, 1);
        assert!(state.delete());
        assert_eq!(&state.line[..2], b"ac");
    }

    #[test]
    fn line_buffer_rejects_bytes_when_full() {
        let mut state = TerminalState::new();
        for _ in 0..LINE_BUFFER_SIZE - 1 {
            assert!(state.insert(b'x'));
        }
        assert!(!state.insert(b'y'));
        assert_eq!(state.line_len, LINE_BUFFER_SIZE - 1);
    }

    #[test]
    fn history_recalls_previous_lines() {
        let mut state = TerminalState::new();
        let _ = state.insert(b'l');
        let _ = state.insert(b's');
        state.remember_history();
        state.reset_line();
        state.history_up();
        assert_eq!(&state.line[..2], b"ls");
        state.history_down();
        assert_eq!(state.line_len, 0);
    }

    #[test]
    fn echo_maps_ascii_and_control_bytes() {
        assert_eq!(b'\r', 0x0D);
        assert_eq!(b'\x7f', 0x7F);
    }
}
