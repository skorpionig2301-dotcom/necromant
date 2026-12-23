//! QPDL v3 (SPL) engine for Samsung Xpress M2020 / M2026.
//!
//! Wire format verified byte-for-byte against a real Windows capture
//! (`m2026_test.prn`) from the Samsung Xpress M2026 driver:
//! - PJL header ending with `@PJL ENTER LANGUAGE = QPDL\r\n`
//! - `BEGIN_PAGE` (0x00, 17 bytes): xres/yres=600, A4 in 300-dpi grid (2481x3508), QPDL v3
//! - `BAND` (0x0C, 11 bytes): band index, width=4864 px (608 B/row), height=128 px, comp=0x11
//!   Payload: magic `ef cd ab 09` + algo0x11 stream + BE u32 byte-sum checksum
//! - `END_PAGE` (0x01, 3 bytes): `01 00 01`
//! - `END_DOC` (0x09, 1 byte) + `@PJL DRIVERSTATUS DEVICE=OFF` + UEL

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// M2020/M2026 SpecialBandWidth for A4 at 600 dpi.
pub const BAND_BYTES_PER_ROW: usize = 608; // 4864 px
pub const BAND_WIDTH_PX: u16 = 4864;
pub const BAND_HEIGHT_PX: u16 = 128;

/// A4 dimensions in the 300-dpi grid required by the QPDL v3 page header.
pub const A4_WIDTH_300DPI: u16 = 2481;  // 0x09B1
pub const A4_HEIGHT_300DPI: u16 = 3508; // 0x0DB4

/// Full 600-dpi page dimensions.
pub const A4_WIDTH_600DPI: usize = BAND_BYTES_PER_ROW * 8; // 4864 px
pub const A4_HEIGHT_600DPI: usize = 7016; // 3508 * 2

const BAND_MAGIC: [u8; 4] = [0xef, 0xcd, 0xab, 0x09];
const COMP_ALGO_0X11: u8 = 0x11;
const UEL: &[u8] = b"\x1b%-12345X";

#[derive(Clone, Copy, Debug)]
pub enum Quality {
    Text,
    Photo,
}

impl Quality {
    pub fn from_name(name: &str) -> Self {
        if name.eq_ignore_ascii_case("photo") {
            Self::Photo
        } else {
            Self::Text
        }
    }
}

enum Transport {
    Tcp(TcpStream),
    Usb,
}

pub struct Printer {
    transport: Transport,
    job_started: bool,
}

impl Printer {
    pub fn open_net(host: &str, port: u16) -> Result<Self, String> {
        let addr: SocketAddr = format!("{host}:{port}")
            .parse()
            .map_err(|_| format!("Неверный адрес принтера: {host}:{port}"))?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("Не удалось подключиться к {host}:{port}: {e}"))?;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
        Ok(Self {
            transport: Transport::Tcp(stream),
            job_started: false,
        })
    }

    pub fn open_usb() -> Self {
        Self {
            transport: Transport::Usb,
            job_started: false,
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        match &mut self.transport {
            Transport::Tcp(stream) => stream
                .write_all(data)
                .map_err(|e| format!("Ошибка отправки по сети: {e}")),
            Transport::Usb => crate::usb_write(data),
        }
    }

    fn ensure_job_header(&mut self) -> Result<(), String> {
        if self.job_started {
            return Ok(());
        }
        let header = build_pjl_header();
        self.write_all(header.as_bytes())?;
        self.job_started = true;
        Ok(())
    }

    fn finish_job(&mut self) -> Result<(), String> {
        if !self.job_started {
            return Ok(());
        }
        let mut tail = Vec::with_capacity(64);
        tail.push(0x09); // END_DOC
        tail.extend_from_slice(UEL);
        tail.extend_from_slice(b"@PJL DRIVERSTATUS DEVICE=OFF\r\n");
        tail.extend_from_slice(UEL);
        self.write_all(&tail)?;
        self.job_started = false;
        Ok(())
    }
}

pub fn present(host: &str, port: u16) -> bool {
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(800)).is_ok()
}

pub fn printer_info(host: &str, port: u16) -> Result<String, String> {
    if present(host, port) {
        Ok("Samsung Xpress M2026 (QPDL v3 / TCP 9100)".to_string())
    } else {
        Err("Принтер не отвечает".to_string())
    }
}

pub fn print_page(
    host: &str,
    port: u16,
    gray: &[u8],
    width: u32,
    height: u32,
    quality: Quality,
) -> Result<(), String> {
    let mut printer = Printer::open_net(host, port)?;
    print_page_with(&mut printer, gray, width, height, quality, true)
}

pub fn print_page_with(
    printer: &mut Printer,
    gray: &[u8],
    width: u32,
    height: u32,
    quality: Quality,
    final_sheet: bool,
) -> Result<(), String> {
    printer.ensure_job_header()?;

    // 1. Begin page (17 bytes, verified against m2026_test.prn)
    let page_hdr = build_begin_page(A4_WIDTH_300DPI, A4_HEIGHT_300DPI, 1);
    printer.write_all(&page_hdr)?;

    // 2. Convert 300-dpi grayscale input to 600-dpi 1-bit packed bitmap (1 = black, 0 = white)
    let mono = raster_to_600dpi_1bit(gray, width as usize, height as usize, quality);

    // 3. Split into 128-row bands and send only non-empty bands
    let band_size = BAND_BYTES_PER_ROW * BAND_HEIGHT_PX as usize;
    let total_bands = mono.len() / band_size;
    for band_idx in 0..total_bands {
        let slice = &mono[band_idx * band_size..(band_idx + 1) * band_size];
        if slice.iter().all(|&b| b == 0) {
            continue; // skip completely blank white band, just like the Windows driver
        }
        let encoded = encode_algo0x11(slice, BAND_BYTES_PER_ROW, BAND_HEIGHT_PX as usize)?;
        let packet = build_band_packet(band_idx as u8, &encoded);
        printer.write_all(&packet)?;
        crate::log_line(&format!("qpdl band {band_idx}: raw={} enc={}", slice.len(), encoded.len()));
    }

    // 4. End page (3 bytes)
    printer.write_all(&[0x01, 0x00, 0x01])?;

    if final_sheet {
        printer.finish_job()?;
    }
    Ok(())
}

fn build_pjl_header() -> String {
    let mut s = String::new();
    s.push_str("\x1b%-12345X@PJL USTATUSOFF\r\n");
    s.push_str("@PJL DRIVERSTATUS DEVICE=ON\r\n");
    s.push_str("@PJL COMMENT SAMSUNG XPS SPL Driver\r\n");
    s.push_str("@PJL JOB NAME=\"Necromant\"\r\n");
    s.push_str("@PJL SET COLORMODE=MONO\r\n");
    s.push_str("@PJL SET RESOLUTION=600\r\n");
    s.push_str("@PJL SET BITSPERPIXEL=1\r\n");
    s.push_str("@PJL SET DUPLEX=OFF\r\n");
    s.push_str("@PJL SET PAPERTYPE=OFF\r\n");
    s.push_str("@PJL SET BANNERSHEET=OFF\r\n");
    s.push_str("@PJL SET TIMESTAMP=OFF\r\n");
    s.push_str("@PJL SET USERNAME=\"Android\"\r\n");
    s.push_str("@PJL SET JOBNAME=\"Necromant\"\r\n");
    s.push_str("@PJL ENTER LANGUAGE = QPDL\r\n");
    s
}

/// Exact 17-byte QPDL v3 BEGIN_PAGE record verified from `m2026_test.prn`:
/// `00 06 00 01 02 09 b1 0d b4 01 00 00 00 00 03 01 06`
fn build_begin_page(width_300dpi: u16, height_300dpi: u16, copies: u16) -> [u8; 17] {
    let [w_hi, w_lo] = width_300dpi.to_be_bytes();
    let [h_hi, h_lo] = height_300dpi.to_be_bytes();
    let [c_hi, c_lo] = copies.to_be_bytes();
    [
        0x00, // RECTYPE: BEGIN_PAGE
        0x06, // yres / 100 = 600 dpi
        c_hi, c_lo,
        0x02, // paper source (auto/tray)
        w_hi, w_lo,
        h_hi, h_lo,
        0x01, // paper type
        0x00,
        0x00, // duplex
        0x00, // tumble
        0x00,
        0x03, // QPDL version 3
        0x01,
        0x06, // xres / 100 = 600 dpi
    ]
}

fn build_band_packet(band_num: u8, compressed: &[u8]) -> Vec<u8> {
    let payload_len = BAND_MAGIC.len() + compressed.len() + 4;
    let mut out = Vec::with_capacity(11 + payload_len);
    // 11-byte band header
    out.push(0x0C);
    out.push(band_num);
    out.extend_from_slice(&BAND_WIDTH_PX.to_be_bytes());
    out.extend_from_slice(&BAND_HEIGHT_PX.to_be_bytes());
    out.push(COMP_ALGO_0X11);
    out.extend_from_slice(&(payload_len as u32).to_be_bytes());

    // Payload: magic + algo0x11 stream + BE u32 byte-sum checksum
    let start = out.len();
    out.extend_from_slice(&BAND_MAGIC);
    out.extend_from_slice(compressed);
    let checksum: u32 = out[start..].iter().fold(0u32, |acc, &b| acc.wrapping_add(b as u32));
    out.extend_from_slice(&checksum.to_be_bytes());
    out
}

/// Scales the grayscale input (typically 300 dpi from CaptPrint.kt) to 600 dpi
/// and converts it to packed 1-bit MSB-first rows (`1` = black dot, `0` = white).
fn raster_to_600dpi_1bit(gray: &[u8], in_w: usize, in_h: usize, quality: Quality) -> Vec<u8> {
    let out_rows = (A4_HEIGHT_600DPI / BAND_HEIGHT_PX as usize) * BAND_HEIGHT_PX as usize;
    let mut out = vec![0u8; out_rows * BAND_BYTES_PER_ROW];
    if in_w == 0 || in_h == 0 || gray.len() < in_w * in_h {
        return out;
    }

    // Simple 2x upscale mapping with optional 4x4 Bayer dithering for photos.
    const BAYER4: [[u8; 4]; 4] = [
        [15, 135, 45, 165],
        [195, 75, 225, 105],
        [60, 180, 30, 150],
        [240, 120, 210, 90],
    ];

    let max_y = (in_h * 2).min(out_rows);
    let max_x = (in_w * 2).min(A4_WIDTH_600DPI);
    for y in 0..max_y {
        let sy = y / 2;
        let row_off = y * BAND_BYTES_PER_ROW;
        let src_row = sy * in_w;
        for x in 0..max_x {
            let lum = gray[src_row + (x / 2)];
            let black = match quality {
                Quality::Text => lum < 160,
                Quality::Photo => lum < BAYER4[y & 3][x & 3],
            };
            if black {
                out[row_off + (x >> 3)] |= 0x80 >> (x & 7);
            }
        }
    }
    out
}

/// TODO: Plug in SpliX's `algo0x11` encoder (GPL-2.0-only, ~120 LOC in
/// `OpenPrinting/splix/src/algo0x11.cpp`).
///
/// Recommended clean integration:
/// 1. Copy `src/algo0x11.cpp` and `include/algo0x11.h` from OpenPrinting/splix
///    into `android/core/vendor/splix/`.
/// 2. Compile via the `cc` crate in `android/core/build.rs` with a 5-line C wrapper:
///    `extern "C" int splix_compress_0x11(const uint8_t* raw, size_t w, size_t h, uint8_t* out, size_t cap);`
/// 3. Call it right here.
fn encode_algo0x11(_raw: &[u8], _bytes_per_row: usize, _height: usize) -> Result<Vec<u8>, String> {
    Err("Подключите кодировщик algo0x11 из OpenPrinting/splix (см. комментарий в qpdl.rs).".into())
}
