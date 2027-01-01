//! Long File Name (LFN) handling for FAT32.

use crate::fat32::Fat32Error;
use alloc::vec::Vec;
use alloc::vec;
use alloc::string::String;

/// LFN entry structure (32 bytes)
#[derive(Clone, Copy, Debug)]
#[repr(C, packed)]
pub struct LfnEntry {
    pub ord: u8,           // Sequence number (1-based, 0x40 on last)
    pub name1: [u16; 5],   // Characters 1-5
    pub attr: u8,          // Always 0x0F
    pub type_: u8,         // Always 0
    pub checksum: u8,      // Checksum of short name
    pub name2: [u16; 6],   // Characters 6-11
    pub fst_clus: u16,     // Always 0
    pub name3: [u16; 2],   // Characters 12-13
}

impl LfnEntry {
    pub const SIZE: usize = 32;
    pub const ATTR_LFN: u8 = 0x0F;
    pub const LAST_SEQ: u8 = 0x40;
    pub const CHARS_PER_ENTRY: usize = 13;
}

/// Calculate LFN checksum of short name (11 bytes)
pub fn lfn_checksum(short_name: &[u8; 11]) -> u8 {
    let mut sum = 0u8;
    for &byte in short_name {
        sum = ((sum & 1) << 7) | (sum >> 1);
        sum = sum.wrapping_add(byte);
    }
    sum
}

/// Validate LFN entry
pub fn is_lfn_entry(entry: &[u8; 32]) -> bool {
    entry[11] == LfnEntry::ATTR_LFN
}

/// Extract UTF-16 characters from LFN entry
pub fn lfn_entry_to_utf16(entry: &[u8; 32]) -> Result<[u16; 13], Fat32Error> {
    if !is_lfn_entry(entry) {
        return Err(Fat32Error::InvalidName);
    }
    
    let mut chars = [0u16; 13];
    
    // Name1: bytes 1-10 (5 u16)
    for i in 0..5 {
        chars[i] = u16::from_le_bytes([entry[1 + i * 2], entry[1 + i * 2 + 1]]);
    }
    
    // Name2: bytes 14-25 (6 u16)
    for i in 0..6 {
        chars[5 + i] = u16::from_le_bytes([entry[14 + i * 2], entry[14 + i * 2 + 1]]);
    }
    
    // Name3: bytes 28-31 (2 u16)
    for i in 0..2 {
        chars[11 + i] = u16::from_le_bytes([entry[28 + i * 2], entry[28 + i * 2 + 1]]);
    }
    
    Ok(chars)
}

/// Assemble UTF-16 name from LFN entries (in physical order, farthest from short name first)
pub fn assemble_lfn(entries: &[[u8; 32]]) -> Result<Vec<u16>, Fat32Error> {
    if entries.is_empty() {
        return Err(Fat32Error::InvalidName);
    }
    
    // Verify sequence
    let n = entries.len();
    for (i, entry) in entries.iter().enumerate() {
        let ord = entry[0];
        let expected_ord = (n - i) as u8;
        let is_last = i == 0;
        
        if is_last {
            if ord & LfnEntry::LAST_SEQ == 0 {
                return Err(Fat32Error::InvalidName);
            }
            if (ord & !LfnEntry::LAST_SEQ) != expected_ord {
                return Err(Fat32Error::InvalidName);
            }
        } else {
            if ord != expected_ord {
                return Err(Fat32Error::InvalidName);
            }
        }
        
        if entry[11] != LfnEntry::ATTR_LFN {
            return Err(Fat32Error::InvalidName);
        }
        if entry[12] != 0 {
            return Err(Fat32Error::InvalidName);
        }
        if u16::from_le_bytes([entry[26], entry[27]]) != 0 {
            return Err(Fat32Error::InvalidName);
        }
    }
    
    // Extract characters
    let mut name = Vec::new();
    for entry in entries {
        let chars = lfn_entry_to_utf16(entry)?;
        for &ch in &chars {
            if ch == 0x0000 {
                break; // Terminator
            }
            if ch == 0xFFFF {
                continue; // Padding
            }
            name.push(ch);
        }
    }
    
    Ok(name)
}

/// Decode UTF-16 to UTF-8 (simple, no surrogate pairs)
pub fn utf16_to_utf8(utf16: &[u16]) -> Result<String, Fat32Error> {
    let mut result = String::new();
    for &ch in utf16 {
        if ch <= 0x7F {
            result.push(ch as u8 as char);
        } else if ch <= 0x7FF {
            result.push(((0xC0 | (ch >> 6)) as u8) as char);
            result.push(((0x80 | (ch & 0x3F)) as u8) as char);
        } else if ch >= 0xD800 && ch <= 0xDFFF {
            // Surrogate pair - reject (not supported in WP2.2)
            return Err(Fat32Error::InvalidName);
        } else {
            result.push(((0xE0 | (ch >> 12)) as u8) as char);
            result.push(((0x80 | ((ch >> 6) & 0x3F)) as u8) as char);
            result.push(((0x80 | (ch & 0x3F)) as u8) as char);
        }
    }
    Ok(result)
}

/// Encode UTF-8 to UTF-16
pub fn utf8_to_utf16(s: &str) -> Result<Vec<u16>, Fat32Error> {
    let mut result = Vec::new();
    for ch in s.chars() {
        let code = ch as u32;
        if code <= 0xFFFF {
            if code >= 0xD800 && code <= 0xDFFF {
                return Err(Fat32Error::InvalidName); // Surrogate
            }
            result.push(code as u16);
        } else {
            return Err(Fat32Error::InvalidName); // Beyond BMP not supported
        }
    }
    Ok(result)
}

/// Create LFN entries from UTF-8 name
pub fn create_lfn_entries(name: &str, short_name: &[u8; 11]) -> Result<Vec<[u8; 32]>, Fat32Error> {
    let utf16 = utf8_to_utf16(name)?;
    
    if utf16.len() > 255 {
        return Err(Fat32Error::NameTooLong);
    }
    
    let checksum = lfn_checksum(short_name);
    let num_entries = (utf16.len() + LfnEntry::CHARS_PER_ENTRY - 1) / LfnEntry::CHARS_PER_ENTRY;
    
    if num_entries > 20 {
        return Err(Fat32Error::NameTooLong);
    }
    
    let mut entries = Vec::new();
    
    for i in 0..num_entries {
        let mut entry = [0u8; 32];
        let start = i * LfnEntry::CHARS_PER_ENTRY;
        let end = (start + LfnEntry::CHARS_PER_ENTRY).min(utf16.len());
        let chunk = &utf16[start..end];
        
        // Ord: last entry gets 0x40 | N, others get sequence number
        let ord = if i == num_entries - 1 {
            LfnEntry::LAST_SEQ | (num_entries as u8)
        } else {
            (i + 1) as u8
        };
        entry[0] = ord;
        entry[11] = LfnEntry::ATTR_LFN;
        entry[12] = 0;
        entry[13] = checksum;
        entry[26] = 0;
        entry[27] = 0;
        
        // Fill name1 (5 chars)
        for j in 0..5 {
            let idx = start + j;
            if idx < end {
                let ch = utf16[idx];
                let bytes = ch.to_le_bytes();
                entry[1 + j * 2] = bytes[0];
                entry[1 + j * 2 + 1] = bytes[1];
            } else if idx == end && end < utf16.len() {
                // Terminator
                entry[1 + j * 2] = 0x00;
                entry[1 + j * 2 + 1] = 0x00;
            } else {
                // Padding
                entry[1 + j * 2] = 0xFF;
                entry[1 + j * 2 + 1] = 0xFF;
            }
        }
        
        // Fill name2 (6 chars)
        for j in 0..6 {
            let idx = start + 5 + j;
            if idx < end {
                let ch = utf16[idx];
                let bytes = ch.to_le_bytes();
                entry[14 + j * 2] = bytes[0];
                entry[14 + j * 2 + 1] = bytes[1];
            } else if idx == end && end < utf16.len() {
                entry[14 + j * 2] = 0x00;
                entry[14 + j * 2 + 1] = 0x00;
            } else {
                entry[14 + j * 2] = 0xFF;
                entry[14 + j * 2 + 1] = 0xFF;
            }
        }
        
        // Fill name3 (2 chars)
        for j in 0..2 {
            let idx = start + 11 + j;
            if idx < end {
                let ch = utf16[idx];
                let bytes = ch.to_le_bytes();
                entry[28 + j * 2] = bytes[0];
                entry[28 + j * 2 + 1] = bytes[1];
            } else if idx == end && end < utf16.len() {
                entry[28 + j * 2] = 0x00;
                entry[28 + j * 2 + 1] = 0x00;
            } else {
                entry[28 + j * 2] = 0xFF;
                entry[28 + j * 2 + 1] = 0xFF;
            }
        }
        
        entries.push(entry);
    }
    
    // Reverse: farthest from short name (highest ord) comes first physically
    entries.reverse();
    
    Ok(entries)
}

/// Validate filename according to FAT32 rules
pub fn validate_filename(name: &str) -> Result<(), Fat32Error> {
    if name.is_empty() {
        return Err(Fat32Error::InvalidName);
    }
    
    // No leading/trailing spaces
    if name.starts_with(' ') || name.ends_with(' ') {
        return Err(Fat32Error::InvalidName);
    }
    
    // No control characters
    for ch in name.chars() {
        if ch as u32 <= 0x1F {
            return Err(Fat32Error::InvalidName);
        }
    }
    
    // No forbidden characters: " * / : < > ? \ |
    for ch in name.chars() {
        match ch {
            '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|' => {
                return Err(Fat32Error::InvalidName);
            }
            _ => {}
        }
    }
    
    // No trailing dot
    if name.ends_with('.') {
        return Err(Fat32Error::InvalidName);
    }
    
    // Not "." or ".."
    if name == "." || name == ".." {
        return Err(Fat32Error::InvalidName);
    }
    
    // Not reserved names (CON, PRN, AUX, NUL, COM1-9, LPT1-9)
    let upper = name.to_uppercase();
    let base = upper.split('.').next().unwrap_or(&upper);
    match base {
        "CON" | "PRN" | "AUX" | "NUL" => return Err(Fat32Error::InvalidName),
        _ if base.starts_with("COM") && base.len() == 4 && base.as_bytes()[3].is_ascii_digit() && base.as_bytes()[3] != b'0' => {
            return Err(Fat32Error::InvalidName);
        }
        _ if base.starts_with("LPT") && base.len() == 4 && base.as_bytes()[3].is_ascii_digit() && base.as_bytes()[3] != b'0' => {
            return Err(Fat32Error::InvalidName);
        }
        _ => {}
    }
    
    // Length check (UTF-16 units)
    let utf16 = utf8_to_utf16(name)?;
    if utf16.len() > 255 {
        return Err(Fat32Error::NameTooLong);
    }
    
    Ok(())
}

/// Simple case folding according to Unicode 15.1 (ASCII + common Latin-1)
/// This is a minimal implementation; full Unicode 15.1 tables would be large
pub fn simple_case_fold(ch: char) -> char {
    match ch {
        'A'..='Z' => ((ch as u8) + 32) as char,
        // Latin-1 additions
        '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00DE}' => {
            char::from_u32((ch as u32) + 32).unwrap_or(ch)
        }
        _ => ch,
    }
}

/// Compare two names with simple case folding
pub fn names_equal_ci(name1: &str, name2: &str) -> bool {
    if name1.len() != name2.len() {
        return false;
    }
    name1.chars().zip(name2.chars()).all(|(c1, c2)| simple_case_fold(c1) == simple_case_fold(c2))
}

/// Decode CP437 byte to Unicode (for short name comparison)
pub fn cp437_to_unicode(byte: u8) -> char {
    // CP437 to Unicode mapping (partial)
    match byte {
        0x80 => '\u{00C7}', // Ç
        0x81 => '\u{00FC}', // ü
        0x82 => '\u{00E9}', // é
        0x83 => '\u{00E2}', // â
        0x84 => '\u{00E4}', // ä
        0x85 => '\u{00E0}', // à
        0x86 => '\u{00E5}', // å
        0x87 => '\u{00E7}', // ç
        0x88 => '\u{00EA}', // ê
        0x89 => '\u{00EB}', // ë
        0x8A => '\u{00E8}', // è
        0x8B => '\u{00EF}', // ï
        0x8C => '\u{00EE}', // î
        0x8D => '\u{00EC}', // ì
        0x8E => '\u{00C4}', // Ä
        0x8F => '\u{00C5}', // Å
        0x90 => '\u{00C9}', // É
        0x91 => '\u{00E6}', // æ
        0x92 => '\u{00C6}', // Æ
        0x93 => '\u{00F4}', // ô
        0x94 => '\u{00F6}', // ö
        0x95 => '\u{00F2}', // ò
        0x96 => '\u{00FB}', // û
        0x97 => '\u{00F9}', // ù
        0x98 => '\u{00FF}', // ÿ
        0x99 => '\u{00D6}', // Ö
        0x9A => '\u{00DC}', // Ü
        0x9B => '\u{00A2}', // ¢
        0x9C => '\u{00A3}', // £
        0x9D => '\u{00A5}', // ¥
        0x9E => '\u{20A7}', // ₧
        0x9F => '\u{0192}', // ƒ
        0xA0 => '\u{00E1}', // á
        0xA1 => '\u{00ED}', // í
        0xA2 => '\u{00F3}', // ó
        0xA3 => '\u{00FA}', // ú
        0xA4 => '\u{00F1}', // ñ
        0xA5 => '\u{00D1}', // Ñ
        0xA6 => '\u{00AA}', // ª
        0xA7 => '\u{00BA}', // º
        0xA8 => '\u{00BF}', // ¿
        0xA9 => '\u{2310}', // ⌐
        0xAA => '\u{00AC}', // ¬
        0xAB => '\u{00BD}', // ½
        0xAC => '\u{00BC}', // ¼
        0xAD => '\u{00BE}', // ¾
        0xAE => '\u{00A6}', // ¦
        0xAF => '\u{00A7}', // §
        0xB0 => '\u{2591}', // ░
        0xB1 => '\u{2592}', // ▒
        0xB2 => '\u{2593}', // ▓
        0xB3 => '\u{2502}', // │
        0xB4 => '\u{2524}', // ┤
        0xB5 => '\u{2561}', // ┡
        0xB6 => '\u{255E}', // ┞
        0xB7 => '\u{255F}', // ┟
        0xB8 => '\u{2562}', // ┢
        0xB9 => '\u{2563}', // ┣
        0xBA => '\u{2564}', // ┤
        0xBB => '\u{2565}', // ┥
        0xBC => '\u{2566}', // ┦
        0xBD => '\u{2567}', // ┧
        0xBE => '\u{2568}', // ┨
        0xBF => '\u{2569}', // ┩
        0xC0 => '\u{256A}', // ┪
        0xC1 => '\u{256B}', // ┫
        0xC2 => '\u{256C}', // ┬
        0xC3 => '\u{256D}', // ┭
        0xC4 => '\u{256E}', // ┮
        0xC5 => '\u{256F}', // ┯
        0xC6 => '\u{2570}', // ┰
        0xC7 => '\u{2571}', // ┱
        0xC8 => '\u{2572}', // ┲
        0xC9 => '\u{256F}', // ┯
        0xCA => '\u{256E}', // ┮
        0xCB => '\u{256D}', // ┭
        0xCC => '\u{256C}', // ┬
        0xCD => '\u{256B}', // ┫
        0xCE => '\u{256A}', // ┪
        0xCF => '\u{2518}', // ┘
        0xD0 => '\u{250C}', // ┌
        0xD1 => '\u{2588}', // █
        0xD2 => '\u{2584}', // ▄
        0xD3 => '\u{258C}', // ▌
        0xD4 => '\u{2590}', // ▐
        0xD5 => '\u{2580}', // ▀
        0xD6 => '\u{03B1}', // α
        0xD7 => '\u{00DF}', // ß
        0xD8 => '\u{0393}', // Γ
        0xD9 => '\u{03C0}', // π
        0xDA => '\u{03A3}', // Σ
        0xDB => '\u{03C3}', // σ
        0xDC => '\u{00B5}', // µ
        0xDD => '\u{03C4}', // τ
        0xDE => '\u{03A6}', // Φ
        0xDF => '\u{0398}', // Θ
        0xE0 => '\u{03A9}', // Ω
        0xE1 => '\u{03B4}', // δ
        0xE2 => '\u{221E}', // ∞
        0xE3 => '\u{03C6}', // φ
        0xE4 => '\u{03B5}', // ε
        0xE5 => '\u{2229}', // ∩
        0xE6 => '\u{2261}', // ≡
        0xE7 => '\u{00B1}', // ±
        0xE8 => '\u{2265}', // ≥
        0xE9 => '\u{2264}', // ≤
        0xEA => '\u{2320}', // ⌠
        0xEB => '\u{2321}', // ⌡
        0xEC => '\u{00F7}', // ÷
        0xED => '\u{2248}', // ≈
        0xEE => '\u{00B0}', // °
        0xEF => '\u{2219}', // ∙
        0xF0 => '\u{00B7}', // ·
        0xF1 => '\u{221A}', // √
        0xF2 => '\u{207F}', // ⁿ
        0xF3 => '\u{00B2}', // ²
        0xF4 => '\u{25A0}', // ■
        0xF5 => '\u{00A0}', // space
        _ => byte as char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    
    #[test]
    fn test_lfn_checksum() {
        let name = *b"HELLO   TXT";
        let checksum = lfn_checksum(&name);
        // Known checksum for the 8.3 form "HELLO   TXT" = 0xF1
        assert_eq!(checksum, 0xF1);
    }
    
    #[test]
    fn test_utf16_conversion() {
        let utf16 = vec![0x0048, 0x0065, 0x006C, 0x006C, 0x006F]; // "Hello"
        let utf8 = utf16_to_utf8(&utf16).unwrap();
        assert_eq!(utf8, "Hello");
        
        let back = utf8_to_utf16(&utf8).unwrap();
        assert_eq!(back, utf16);
    }
    
    #[test]
    fn test_validate_filename() {
        assert!(validate_filename("hello.txt").is_ok());
        assert!(validate_filename("Hello World.txt").is_ok());
        assert!(validate_filename("test").is_ok());
        assert!(validate_filename("a").is_ok());
        
        // Invalid names
        assert!(validate_filename("").is_err());
        assert!(validate_filename(" ").is_err());
        assert!(validate_filename(" test").is_err());
        assert!(validate_filename("test ").is_err());
        assert!(validate_filename("test\0.txt").is_err());
        assert!(validate_filename("test?").is_err());
        assert!(validate_filename("test*").is_err());
        assert!(validate_filename("test/").is_err());
        assert!(validate_filename("test:").is_err());
        assert!(validate_filename("test<").is_err());
        assert!(validate_filename("test>").is_err());
        assert!(validate_filename("test?").is_err());
        assert!(validate_filename("test\\").is_err());
        assert!(validate_filename("test|").is_err());
        assert!(validate_filename("test.").is_err());
        assert!(validate_filename(".").is_err());
        assert!(validate_filename("..").is_err());
        assert!(validate_filename("CON").is_err());
        assert!(validate_filename("PRN").is_err());
        assert!(validate_filename("AUX").is_err());
        assert!(validate_filename("NUL").is_err());
        assert!(validate_filename("COM1").is_err());
        assert!(validate_filename("COM9").is_err());
        assert!(validate_filename("LPT1").is_err());
        assert!(validate_filename("LPT9").is_err());
    }
    
    #[test]
    fn test_simple_case_fold() {
        assert_eq!(simple_case_fold('A'), 'a');
        assert_eq!(simple_case_fold('Z'), 'z');
        assert_eq!(simple_case_fold('a'), 'a');
        assert_eq!(simple_case_fold('0'), '0');
    }
    
    #[test]
    fn test_cp437_unicode() {
        assert_eq!(cp437_to_unicode(0x8E), '\u{00C4}'); // Ä
        assert_eq!(cp437_to_unicode(0x84), '\u{00E4}'); // ä
        assert_eq!(cp437_to_unicode(0x41), 'A');
        assert_eq!(cp437_to_unicode(0x61), 'a');
    }
    
    #[test]
    fn test_names_equal_ci() {
        assert!(names_equal_ci("hello.txt", "HELLO.TXT"));
        assert!(names_equal_ci("ReadMe.txt", "README.TXT"));
        assert!(names_equal_ci("Test", "TEST"));
        assert!(!names_equal_ci("hello", "world"));
    }
}