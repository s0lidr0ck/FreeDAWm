//! The stable identifiers of the exported plug-ins. A DAW project stores these: once released,
//! **they never change** (the tests pin every one of them).
//!
//! - CLAP plug-in id: `com.freedawm.<engine id>` (`com.freedawm.fs_comp`).
//! - VST3 class id (FUID, 16 bytes): two 64-bit FNV-1a hashes of `com.freedawm.vst3.<engine id>`,
//!   the first with FNV's standard offset basis, the second with that basis XOR
//!   `0x9E37_79B9_7F4A_7C15`; the four 32-bit words are `hi(h1) lo(h1) hi(h2) lo(h2)`, laid out
//!   in memory the way the SDK's `INLINE_UID(l1, l2, l3, l4)` does on each platform (COM GUID
//!   order on Windows), so the id's text form (the four words in hex) is the same everywhere.
//! - Parameter id (VST3 `ParamID` and CLAP `clap_id` alike): the 32-bit FNV-1a hash of the
//!   parameter's `soundcraft_dsp` id (`ParamInfo::id`, e.g. `threshold`), top bit cleared (VST3
//!   reserves ids from 2^31 for hosts). Ids are unique within each plug-in (tested).

/// FNV-1a 64-bit offset basis.
const FNV64_BASIS: u64 = 0xCBF2_9CE4_8422_2325;
const FNV64_PRIME: u64 = 0x0000_0100_0000_01B3;
const FNV32_BASIS: u32 = 0x811C_9DC5;
const FNV32_PRIME: u32 = 0x0100_0193;
/// The second class-id hash's seed (XORed into the basis).
const SECOND_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// 64-bit FNV-1a of `bytes` from `basis`.
pub const fn fnv1a64(bytes: &[u8], basis: u64) -> u64 {
    let mut h = basis;
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(FNV64_PRIME);
        i += 1;
    }
    h
}

/// 32-bit FNV-1a of `bytes`.
pub const fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut h = FNV32_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u32;
        h = h.wrapping_mul(FNV32_PRIME);
        i += 1;
    }
    h
}

/// The CLAP id of an engine (`com.freedawm.fs_comp`).
pub fn clap_id(engine: &str) -> String {
    format!("com.freedawm.{engine}")
}

/// The VST3 class id of an engine as the four words of `INLINE_UID`.
pub fn class_words(engine: &str) -> [u32; 4] {
    let key = format!("com.freedawm.vst3.{engine}");
    let h1 = fnv1a64(key.as_bytes(), FNV64_BASIS);
    let h2 = fnv1a64(key.as_bytes(), FNV64_BASIS ^ SECOND_SEED);
    [(h1 >> 32) as u32, h1 as u32, (h2 >> 32) as u32, h2 as u32]
}

/// The class id's text form: the four words in upper-case hex (as moduleinfo.json and most hosts
/// show a VST3 class id).
pub fn class_id_string(engine: &str) -> String {
    class_words(engine).iter().map(|w| format!("{w:08X}")).collect()
}

/// The 16 bytes of a class id as the SDK lays `INLINE_UID(l1, l2, l3, l4)` out in memory: COM
/// GUID order on Windows (first word little-endian, the next two 16-bit halves swapped), big
/// endian elsewhere.
pub fn tuid(words: [u32; 4]) -> [u8; 16] {
    let [a, b, c, d] = words;
    let mut out = [0u8; 16];
    let first: [u8; 8] = if cfg!(windows) {
        let a = a.to_le_bytes();
        let b = b.to_be_bytes();
        [a[0], a[1], a[2], a[3], b[1], b[0], b[3], b[2]]
    } else {
        let a = a.to_be_bytes();
        let b = b.to_be_bytes();
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]]
    };
    out[..8].copy_from_slice(&first);
    out[8..12].copy_from_slice(&c.to_be_bytes());
    out[12..].copy_from_slice(&d.to_be_bytes());
    out
}

/// The parameter id of a `soundcraft_dsp` parameter id.
pub const fn param_id(param: &str) -> u32 {
    fnv1a32(param.as_bytes()) & 0x7FFF_FFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_matches_the_reference_vectors() {
        // The published FNV-1a test vectors.
        assert_eq!(fnv1a32(b""), 0x811C_9DC5);
        assert_eq!(fnv1a32(b"a"), 0xE40C_292C);
        assert_eq!(fnv1a64(b"", FNV64_BASIS), 0xCBF2_9CE4_8422_2325);
        assert_eq!(fnv1a64(b"a", FNV64_BASIS), 0xAF63_DC4C_8601_EC8C);
    }

    #[test]
    fn tuid_follows_inline_uid() {
        let t = tuid([0x0102_0304, 0x0506_0708, 0x090A_0B0C, 0x0D0E_0F10]);
        if cfg!(windows) {
            assert_eq!(t[..8], [4, 3, 2, 1, 6, 5, 8, 7]);
        } else {
            assert_eq!(t[..8], [1, 2, 3, 4, 5, 6, 7, 8]);
        }
        assert_eq!(t[8..], [9, 10, 11, 12, 13, 14, 15, 16]);
    }

    /// Released ids: a project saved with these plug-ins finds them by these. Never change.
    #[test]
    fn released_ids_are_pinned() {
        let want = [
            ("fs_comp", "0154864E4C93E4EE6B0B7F5DAAF1961D"),
            ("fs_delay", "14CA9CBB0C3DE42CB01B199E7E36D821"),
            ("fs_dist", "62EA8266764B4C8D6F2B5F45BA336632"),
            ("fs_twine", "48066CFF1CBFAA3E311AF78D12CED277"),
            ("fs_amp", "3E95C1AF8396116D7F82891EDBAF6C60"),
            ("fs_sat", "DD1A9BAFDE1C146BF663CF1F1E581472"),
            ("fs_tape", "7209F9EE2668C5195E8798C8D0142D96"),
            ("fs_filter", "2AE93282BD2F245BBA92D08B68071FC8"),
            ("fs_reverb", "28AFAACE929C67C1134B045FCC9C3232"),
            ("fs_chamber", "4E71E3C8F3D2186DFD573CCD0ED78368"),
            ("fs_mod", "1D8E25AF7155D72716D9951EA0342072"),
            ("fs_pitch", "DBDD51A8FC115215F32953CB6816620C"),
            ("fs_transient", "A61AD67C553DB0719AA2A5F98E468A88"),
            ("fs_swale", "89DC6DA95C4223F99B5A06E7BD80E188"),
            ("fs_sift", "8B3C5ED642AAD757484F3BE0B65A3310"),
            ("fs_manners", "457D444C24E4EDB5E74A248CF992BEB0"),
            ("fs_vint", "9726ACFFE5A56016B01A55B6C36E53E9"),
            ("rez", "EE2910485ADBA86068210E1B10984E27"),
            ("lull", "934F125C7C975808FC0DE773714F4495"),
            ("sprawl", "BACD577F26C94076F38C4F6D537AAE23"),
            ("keel", "D2566620C753FDA642CE53496C20D6BB"),
            ("heft", "A38A1E39C25830A682C16B506977A9AB"),
            ("spectrum", "B192B4C0A17CB234E663FAE36ADD96C5"),
            ("loudness", "0A510D4BA91118D069AF77467D1588FD"),
            ("phase_meter", "51E76AE5E8E26110338A2064349AA87B"),
            ("tuner", "1C11C94A9CCE7EC5BD7868EAEA342072"),
            ("fs_cleanq", "619F9037DBF79A49D49FCE140892763E"),
            ("fs_copyq", "01B5870C37BB40B3787BCF29D3D74096"),
            ("fs_levelup", "A62658C24C3F9504129E3901335406B1"),
            ("fs_shale", "67CC0D088CE619EE960CBEDCEA1CBA97"),
            ("autopitch", "9BCE679383ED0AE6D0EBE30AA26493C1"),
            ("subtractive_synth", "E6EA0D17D75BC7CAAD3E538222DEAF8D"),
            ("fm_synth", "EA9B7409DB7DF67BA4C22BD7E434DBEA"),
            ("wavetable_synth", "D49B8D6BD768CA3BE556D42950BD83A8"),
            ("sampler", "4B5903B46C0B9CA931B7A621E6955366"),
            ("multisampler", "9E7B077B6C7533CC620BC89745A75939"),
            ("juke", "5684C32C7413EF5A7E164643450CB09B"),
        ];
        for (engine, class) in want {
            assert_eq!(class_id_string(engine), class, "{engine}");
            assert_eq!(clap_id(engine), format!("com.freedawm.{engine}"));
        }
        assert_eq!(crate::EXPORTS.map(|e| e.id), want.map(|w| w.0), "the exports, in factory order");
        assert_eq!(param_id("bypass"), 0x5DCB_1CAD);
        assert_eq!(param_id("threshold"), 0x4939_F3F8);
        assert_eq!(param_id("mix"), 0x578F_5B61);
    }
}
