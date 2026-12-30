use crate::console::{debug_write, inb, outb};
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicBool, Ordering};

const KEYBOARD_DATA_PORT: u16 = 0x60;
const KEYBOARD_STATUS_PORT: u16 = 0x64;
const KEYBOARD_COMMAND_PORT: u16 = 0x64;

const KBC_CMD_READ_CONFIG: u8 = 0x20;
const KBC_CMD_WRITE_CONFIG: u8 = 0x60;
const KBC_CMD_DISABLE_PORT2: u8 = 0xA7;
const KBC_CMD_ENABLE_PORT1: u8 = 0xAE;
const KBC_CMD_TEST_PORT1: u8 = 0xAB;
const KBC_CMD_SELF_TEST: u8 = 0xAA;

const KEYBOARD_CONFIG_PORT1_IRQ: u8 = 0x01;
const KEYBOARD_CONFIG_PORT1_CLOCK: u8 = 0x10;
const KEYBOARD_CONFIG_PORT1_TRANSLATE: u8 = 0x40;

const STATUS_OUTPUT_FULL: u8 = 0x01;
const STATUS_INPUT_FULL: u8 = 0x02;
const STATUS_SYSTEM_FLAG: u8 = 0x04;
const STATUS_CMD_DATA: u8 = 0x08;
const STATUS_KEYBOARD_LOCKED: u8 = 0x10;
const STATUS_TIMEOUT: u8 = 0x20;
const STATUS_PARITY_ERROR: u8 = 0x40;
const STATUS_GENERAL_TIMEOUT: u8 = 0x80;

const SCANCODE_RELEASE: u8 = 0xF0;
const SCANCODE_EXTENDED: u8 = 0xE0;
const SCANCODE_EXTENDED2: u8 = 0xE1;

const BUFFER_SIZE: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub scancode: u8,
    pub ascii: u8,
    pub pressed: bool,
    pub extended: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub caps_lock: bool,
}

impl KeyEvent {
    const fn empty() -> Self {
        Self {
            scancode: 0,
            ascii: 0,
            pressed: false,
            extended: false,
            shift: false,
            ctrl: false,
            alt: false,
            caps_lock: false,
        }
    }
}

struct KeyboardState {
    buffer: [KeyEvent; BUFFER_SIZE],
    head: usize,
    tail: usize,
    shift_pressed: bool,
    ctrl_pressed: bool,
    alt_pressed: bool,
    caps_lock: bool,
    num_lock: bool,
    scroll_lock: bool,
    extended_prefix: bool,
    extended2_prefix: bool,
    release_prefix: bool,
    paused: bool,
}

impl KeyboardState {
    const fn new() -> Self {
        Self {
            buffer: [KeyEvent::empty(); BUFFER_SIZE],
            head: 0,
            tail: 0,
            shift_pressed: false,
            ctrl_pressed: false,
            alt_pressed: false,
            caps_lock: false,
            num_lock: true,
            scroll_lock: false,
            extended_prefix: false,
            extended2_prefix: false,
            release_prefix: false,
            paused: false,
        }
    }

    fn is_full(&self) -> bool {
        (self.head + 1) % BUFFER_SIZE == self.tail
    }

    fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    fn push(&mut self, event: KeyEvent) {
        if !self.is_full() {
            self.buffer[self.head] = event;
            self.head = (self.head + 1) % BUFFER_SIZE;
        }
    }

    fn pop(&mut self) -> Option<KeyEvent> {
        if self.is_empty() {
            None
        } else {
            let event = self.buffer[self.tail];
            self.tail = (self.tail + 1) % BUFFER_SIZE;
            Some(event)
        }
    }
}

static KEYBOARD_STATE: SpinLock<KeyboardState> = SpinLock::new(KeyboardState::new());
static KEYBOARD_INITIALIZED: AtomicBool = AtomicBool::new(false);

fn kbc_wait_input() {
    for _ in 0..100000 {
        let status = unsafe { inb(KEYBOARD_STATUS_PORT) };
        if (status & STATUS_INPUT_FULL) == 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

fn kbc_wait_output() {
    for _ in 0..100000 {
        let status = unsafe { inb(KEYBOARD_STATUS_PORT) };
        if (status & STATUS_OUTPUT_FULL) != 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

fn kbc_send_command(cmd: u8) {
    kbc_wait_input();
    unsafe { outb(KEYBOARD_COMMAND_PORT, cmd) };
}

fn kbc_send_data(data: u8) {
    kbc_wait_input();
    unsafe { outb(KEYBOARD_DATA_PORT, data) };
}

fn kbc_read_data() -> u8 {
    kbc_wait_output();
    unsafe { inb(KEYBOARD_DATA_PORT) }
}

fn kbc_flush_output() {
    for _ in 0..16 {
        let status = unsafe { inb(KEYBOARD_STATUS_PORT) };
        if (status & STATUS_OUTPUT_FULL) != 0 {
            let _ = unsafe { inb(KEYBOARD_DATA_PORT) };
        } else {
            break;
        }
    }
}

pub fn init_keyboard() -> Result<(), &'static str> {
    if KEYBOARD_INITIALIZED.load(Ordering::Acquire) {
        return Ok(());
    }

    unsafe { debug_write(b"SYSTEMES: Initializing PS/2 keyboard...\r\n") };

    kbc_flush_output();

    kbc_send_command(KBC_CMD_DISABLE_PORT2);
    kbc_wait_input();

    kbc_send_command(KBC_CMD_READ_CONFIG);
    let config = kbc_read_data();

    // Keep controller translation enabled so the keys send Set 1 scancodes,
    // which match the decoding table below.
    let new_config = (config | KEYBOARD_CONFIG_PORT1_IRQ | KEYBOARD_CONFIG_PORT1_TRANSLATE)
        & !KEYBOARD_CONFIG_PORT1_CLOCK;
    kbc_send_command(KBC_CMD_WRITE_CONFIG);
    kbc_send_data(new_config);

    kbc_send_command(KBC_CMD_SELF_TEST);
    let result = kbc_read_data();
    if result != 0x55 {
        unsafe { debug_write(b"SYSTEMES: KBC self-test failed\r\n") };
    }

    kbc_send_command(KBC_CMD_TEST_PORT1);
    let result = kbc_read_data();
    if result != 0x00 {
        unsafe { debug_write(b"SYSTEMES: Port 1 test failed\r\n") };
    }

    kbc_send_command(KBC_CMD_ENABLE_PORT1);

    kbc_send_data(0xF4);
    let ack = kbc_read_data();
    if ack != 0xFA {
        unsafe { debug_write(b"SYSTEMES: Keyboard enable failed\r\n") };
        return Err("Keyboard enable failed");
    }

    kbc_send_data(0xED);
    kbc_read_data();
    kbc_send_data(0x02);
    kbc_read_data();

    KEYBOARD_INITIALIZED.store(true, Ordering::Release);
    unsafe { debug_write(b"SYSTEMES: PS/2 keyboard initialized\r\n") };
    Ok(())
}

pub fn is_keyboard_initialized() -> bool {
    KEYBOARD_INITIALIZED.load(Ordering::Acquire)
}

pub fn handle_keyboard_irq() {
    // Drain every pending byte of a multi-byte sequence from the controller.
    for _ in 0..16 {
        let status = unsafe { inb(KEYBOARD_STATUS_PORT) };
        if status & STATUS_OUTPUT_FULL == 0 {
            break;
        }
        // Ignore auxiliary (mouse) data when the status bit 5 is set.
        if status & 0x20 != 0 {
            continue;
        }
        let scancode = unsafe { inb(KEYBOARD_DATA_PORT) };
        process_scancode(scancode);
    }
}

fn process_scancode(raw: u8) {
    let mut state = KEYBOARD_STATE.lock();

    if raw == SCANCODE_EXTENDED {
        state.extended_prefix = true;
        return;
    }
    if raw == SCANCODE_EXTENDED2 || raw == 0xE1 {
        // Pause/Break sentinel bytes carry no printable key.
        state.extended2_prefix = true;
        return;
    }
    if raw == SCANCODE_RELEASE {
        // Set 2 release prefix; tolerated if translation is ever disabled.
        state.release_prefix = true;
        return;
    }

    // Translated Set 1: bit 7 marks a break (release) code.
    let pressed = raw & 0x80 == 0;
    let scancode = raw & 0x7F;
    let extended = state.extended_prefix;

    state.extended_prefix = false;
    state.extended2_prefix = false;
    state.release_prefix = false;

    let (ascii, special) = scancode_to_ascii(scancode, extended, state.shift_pressed, state.caps_lock);

    if special {
        match scancode {
            0x2A | 0x36 => state.shift_pressed = pressed,
            0x1D => state.ctrl_pressed = pressed,
            0x38 => state.alt_pressed = pressed,
            0x3A => {
                if pressed {
                    state.caps_lock = !state.caps_lock;
                    update_leds(&mut state);
                }
            }
            0x45 => {
                if pressed {
                    state.num_lock = !state.num_lock;
                    update_leds(&mut state);
                }
            }
            0x46 => {
                if pressed {
                    state.scroll_lock = !state.scroll_lock;
                    update_leds(&mut state);
                }
            }
            _ => {}
        }
    }

    let event = KeyEvent {
        scancode,
        ascii,
        pressed,
        extended,
        shift: state.shift_pressed,
        ctrl: state.ctrl_pressed,
        alt: state.alt_pressed,
        caps_lock: state.caps_lock,
    };

    state.push(event);
}

fn update_leds(state: &mut KeyboardState) {
    let mut leds = 0u8;
    if state.scroll_lock { leds |= 0x01; }
    if state.num_lock { leds |= 0x02; }
    if state.caps_lock { leds |= 0x04; }

    kbc_send_data(0xED);
    kbc_read_data();
    kbc_send_data(leds);
    kbc_read_data();
}

fn scancode_to_ascii(scancode: u8, extended: bool, shift: bool, caps_lock: bool) -> (u8, bool) {
    let mut special = false;
    let ascii = match scancode {
        0x01 => { special = true; 0 },
        0x02 => if shift { b'!' } else { b'1' },
        0x03 => if shift { b'@' } else { b'2' },
        0x04 => if shift { b'#' } else { b'3' },
        0x05 => if shift { b'$' } else { b'4' },
        0x06 => if shift { b'%' } else { b'5' },
        0x07 => if shift { b'^' } else { b'6' },
        0x08 => if shift { b'&' } else { b'7' },
        0x09 => if shift { b'*' } else { b'8' },
        0x0A => if shift { b'(' } else { b'9' },
        0x0B => if shift { b')' } else { b'0' },
        0x0C => if shift { b'_' } else { b'-' },
        0x0D => if shift { b'+' } else { b'=' },
        0x0E => { special = true; b'\x08' },
        0x0F => { special = true; b'\t' },
        0x10 => map_letter(b'q', shift, caps_lock),
        0x11 => map_letter(b'w', shift, caps_lock),
        0x12 => map_letter(b'e', shift, caps_lock),
        0x13 => map_letter(b'r', shift, caps_lock),
        0x14 => map_letter(b't', shift, caps_lock),
        0x15 => map_letter(b'y', shift, caps_lock),
        0x16 => map_letter(b'u', shift, caps_lock),
        0x17 => map_letter(b'i', shift, caps_lock),
        0x18 => map_letter(b'o', shift, caps_lock),
        0x19 => map_letter(b'p', shift, caps_lock),
        0x1A => if shift { b'{' } else { b'[' },
        0x1B => if shift { b'}' } else { b']' },
        0x1C => { special = true; b'\n' },
        0x1D => { special = true; 0 },
        0x1E => map_letter(b'a', shift, caps_lock),
        0x1F => map_letter(b's', shift, caps_lock),
        0x20 => map_letter(b'd', shift, caps_lock),
        0x21 => map_letter(b'f', shift, caps_lock),
        0x22 => map_letter(b'g', shift, caps_lock),
        0x23 => map_letter(b'h', shift, caps_lock),
        0x24 => map_letter(b'j', shift, caps_lock),
        0x25 => map_letter(b'k', shift, caps_lock),
        0x26 => map_letter(b'l', shift, caps_lock),
        0x27 => if shift { b':' } else { b';' },
        0x28 => if shift { b'"' } else { b'\'' },
        0x29 => if shift { b'~' } else { b'`' },
        0x2A => { special = true; 0 },
        0x2B => if shift { b'|' } else { b'\\' },
        0x2C => map_letter(b'z', shift, caps_lock),
        0x2D => map_letter(b'x', shift, caps_lock),
        0x2E => map_letter(b'c', shift, caps_lock),
        0x2F => map_letter(b'v', shift, caps_lock),
        0x30 => map_letter(b'b', shift, caps_lock),
        0x31 => map_letter(b'n', shift, caps_lock),
        0x32 => map_letter(b'm', shift, caps_lock),
        0x33 => if shift { b'<' } else { b',' },
        0x34 => if shift { b'>' } else { b'.' },
        0x35 => if shift { b'?' } else { b'/' },
        0x36 => { special = true; 0 },
        0x37 => if extended { 0 } else { b'*' },
        0x38 => { special = true; 0 },
        0x39 => b' ',
        0x3A => { special = true; 0 },
        0x3B..=0x44 => { special = true; 0 },
        0x45 => { special = true; 0 },
        0x46 => { special = true; 0 },
        0x47 => { special = true; if extended { 0 } else { b'7' } },
        0x48 => { special = true; if extended { 0 } else { b'8' } },
        0x49 => { special = true; if extended { 0 } else { b'9' } },
        0x4A => if extended { 0 } else { b'-' },
        0x4B => { special = true; if extended { 0 } else { b'4' } },
        0x4C => { special = true; if extended { 0 } else { b'5' } },
        0x4D => { special = true; if extended { 0 } else { b'6' } },
        0x4E => if extended { 0 } else { b'+' },
        0x4F => { special = true; if extended { 0 } else { b'1' } },
        0x50 => { special = true; if extended { 0 } else { b'2' } },
        0x51 => { special = true; if extended { 0 } else { b'3' } },
        0x52 => { special = true; if extended { 0 } else { b'0' } },
        0x53 => { special = true; if extended { 0 } else { b'.' } },
        0x54..=0x57 => { special = true; 0 },
        0x58 => { special = true; 0 },
        _ => 0,
    };
    (ascii, special)
}

fn map_letter(base: u8, shift: bool, caps_lock: bool) -> u8 {
    let upper = shift ^ caps_lock;
    if upper {
        base.to_ascii_uppercase()
    } else {
        base
    }
}

pub fn poll_key() -> Option<KeyEvent> {
    KEYBOARD_STATE.lock().pop()
}

pub fn read_key() -> KeyEvent {
    loop {
        if let Some(event) = poll_key() {
            return event;
        }
        core::hint::spin_loop();
    }
}

pub fn read_ascii() -> u8 {
    loop {
        let event = read_key();
        if event.pressed && event.ascii != 0 {
            return event.ascii;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancode_to_ascii_basic() {
        assert_eq!(scancode_to_ascii(0x02, false, false, false), (b'1', false));
        assert_eq!(scancode_to_ascii(0x02, false, true, false), (b'!', false));
        assert_eq!(scancode_to_ascii(0x1C, false, false, false), (b'\n', true));
        assert_eq!(scancode_to_ascii(0x39, false, false, false), (b' ', false));
    }

    #[test]
    fn map_letter_caps_lock() {
        assert_eq!(map_letter(b'a', false, false), b'a');
        assert_eq!(map_letter(b'a', true, false), b'A');
        assert_eq!(map_letter(b'a', false, true), b'A');
        assert_eq!(map_letter(b'a', true, true), b'a');
    }

    #[test]
    fn keyboard_state_buffer() {
        let mut state = KeyboardState::new();
        assert!(state.is_empty());
        assert!(!state.is_full());

        let event = KeyEvent { scancode: 0x1C, ascii: b'\n', pressed: true, extended: false, shift: false, ctrl: false, alt: false, caps_lock: false };
        state.push(event);
        assert!(!state.is_empty());
        assert_eq!(state.pop(), Some(event));
        assert!(state.is_empty());
    }
}