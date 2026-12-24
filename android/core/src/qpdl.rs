//! QPDL v3 (SPL) engine for Samsung Xpress M2020 / M2026.
//!
//! Pure-Rust implementation verified byte-for-byte against `m2026_test.prn`
//! and OpenPrinting/splix `algo0x11` (GPL-2.0):
//! - PJL header ending with `@PJL ENTER LANGUAGE = QPDL\r\n`
//! - `BEGIN_PAGE` (0x00, 17 bytes): 600 dpi, A4 in 300-dpi grid (2481x3508), QPDL v3
//! - `BAND` (0x0C, 11 bytes): band index, width=4864 px (608 B/row), height=128 px, comp=0x11
//!   Band bitmap uses `inverseByte` (0xFF=white, 0x00=black) and `reverseLineColumn`
//!   layout: `band[x_byte * 128 + y]`.
//!   Payload: magic `ef cd ab 09` + algo0x11 stream + BE u32 byte-sum checksum.
//! - `END_PAGE` (0x01, 3 bytes): `01 00 01`
//! - `END_DOC` (0x09, 1 byte) + `@PJL DRIVERSTATUS DEVICE=OFF` + UEL

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub const BAND_BYTES_PER_ROW: usize = 608; // 4864 px @ 600 dpi (SpecialBandWidth)
pub const BAND_WIDTH_PX: u16 = 4864;
pub const BAND_HEIGHT_PX: u16 = 128;

pub const A4_WIDTH_300DPI: u16 = 2481;  // 0x09B1
pub const A4_HEIGHT_300DPI: u16 = 3508; // 0x0DB4

pub const A4_WIDTH_600DPI: usize = BAND_BYTES_PER_ROW * 8; // 4864 px
pub const A4_HEIGHT_600DPI: usize = 7016; // 3508 * 2

const BAND_MAGIC: [u8; 4] = [0xef, 0xcd, 0xab, 0x09];
const COMP_ALGO_0X11: u8 = 0x11;
const UEL: &[u8] = b"\x1b%-12345X";

// algo0x11 constants (from OpenPrinting/splix)
const COMPRESS_SAMPLE_RATE: usize = 0x800;
const TABLE_PTR_SIZE: usize = 0x40;
const MAX_UNCOMPRESSED_BYTES: usize = 0x80;
const MAX_COMPRESSED_BYTES: usize = 0x202;
const MIN_COMPRESSED_BYTES: usize = 0x2;
const COMPRESSION_FLAG: u8 = 0x80;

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

    // 2. Render bands directly in SpliX `reverseLineColumn` + `inverseByte` format
    let total_bands = A4_HEIGHT_600DPI / BAND_HEIGHT_PX as usize;
    let band_size = BAND_BYTES_PER_ROW * BAND_HEIGHT_PX as usize;
    let mut band_buf = vec![0xFFu8; band_size];

    let in_w = width as usize;
    let in_h = height as usize;
    let has_pixels = in_w > 0 && in_h > 0 && gray.len() >= in_w * in_h;

    const BAYER4: [[u8; 4]; 4] = [
        [15, 135, 45, 165],
        [195, 75, 225, 105],
        [60, 180, 30, 150],
        [240, 120, 210, 90],
    ];

    for band_idx in 0..total_bands {
        band_buf.fill(0xFF);
        let y_base = band_idx * BAND_HEIGHT_PX as usize;
        let mut any_ink = false;

        if has_pixels {
            let max_x = (in_w * 2).min(A4_WIDTH_600DPI);
            for local_y in 0..BAND_HEIGHT_PX as usize {
                let y = y_base + local_y;
                let sy = y / 2;
                if sy >= in_h {
                    break;
                }
                let src_row = sy * in_w;
                for x in 0..max_x {
                    let lum = gray[src_row + (x / 2)];
                    let black = match quality {
                        Quality::Text => lum < 160,
                        Quality::Photo => lum < BAYER4[y & 3][x & 3],
                    };
                    if black {
                        // inverseByte: clear bit to 0 for black ink
                        // reverseLineColumn: band[x_byte * 128 + local_y]
                        let x_byte = x >> 3;
                        band_buf[x_byte * BAND_HEIGHT_PX as usize + local_y] &=
                            !(0x80 >> (x & 7));
                        any_ink = true;
                    }
                }
            }
        }

        if !any_ink {
            continue; // skip completely white band, just like the Windows driver
        }

        let encoded = encode_algo0x11(&band_buf);
        let packet = build_band_packet(band_idx as u8, &encoded);
        printer.write_all(&packet)?;
        crate::log_line(&format!(
            "qpdl band {band_idx}: raw={} enc={}",
            band_buf.len(),
            encoded.len()
        ));
    }

    // 3. End page (3 bytes)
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

fn build_begin_page(width_300dpi: u16, height_300dpi: u16, copies: u16) -> [u8; 17] {
    let [w_hi, w_lo] = width_300dpi.to_be_bytes();
    let [h_hi, h_lo] = height_300dpi.to_be_bytes();
    let [c_hi, c_lo] = copies.to_be_bytes();
    [
        0x00, // RECTYPE: BEGIN_PAGE
        0x06, // yres / 100 = 600 dpi
        c_hi, c_lo,
        0x02, // paper source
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
    out.push(0x0C);
    out.push(band_num);
    out.extend_from_slice(&BAND_WIDTH_PX.to_be_bytes());
    out.extend_from_slice(&BAND_HEIGHT_PX.to_be_bytes());
    out.push(COMP_ALGO_0X11);
    out.extend_from_slice(&(payload_len as u32).to_be_bytes());

    let start = out.len();
    out.extend_from_slice(&BAND_MAGIC);
    out.extend_from_slice(compressed);
    let checksum: u32 = out[start..]
        .iter()
        .fold(0u32, |acc, &b| acc.wrapping_add(b as u32));
    out.extend_from_slice(&checksum.to_be_bytes());
    out
}

/// Pure-Rust port of OpenPrinting/splix `Algo0x11`.
fn encode_algo0x11(data: &[u8]) -> Vec<u8> {
    let size = data.len();

    // 1. Lookup best occurrence offsets
    let mut occurs: Vec<(u32, usize)> = (0..COMPRESS_SAMPLE_RATE).map(|i| (0u32, i)).collect();
    let mut i = COMPRESS_SAMPLE_RATE;
    while i < size {
        let b = data[i];
        for j in 1..COMPRESS_SAMPLE_RATE {
            if data[i - j] == b {
                occurs[j - 1].0 += 1;
            }
        }
        i += COMPRESS_SAMPLE_RATE;
    }
    occurs.sort_unstable_by(|a, b| b.0.cmp(&a.0));

    let mut ptr_array = [0usize; TABLE_PTR_SIZE];
    let mut one_present = false;
    for k in 0..TABLE_PTR_SIZE {
        let dist = occurs[k].1 + 1;
        ptr_array[k] = dist;
        if dist == 1 {
            one_present = true;
        }
    }
    if !one_present {
        ptr_array[TABLE_PTR_SIZE - 1] = 1;
    }

    // 2. Write header: uncompSize (u32 LE) + ptrArray (64 * u16 LE)
    let mut uncomp_size = ptr_array.iter().copied().max().unwrap_or(0);
    if uncomp_size > MAX_UNCOMPRESSED_BYTES {
        uncomp_size = MAX_UNCOMPRESSED_BYTES;
    }
    if uncomp_size > size {
        uncomp_size = size;
    }

    let mut out = Vec::with_capacity(size.min(16384) + 256);
    out.extend_from_slice(&(uncomp_size as u32).to_le_bytes());
    for &p in &ptr_array {
        out.extend_from_slice(&(p as u16).to_le_bytes());
    }
    out.extend_from_slice(&data[..uncomp_size]);

    // 3. Compress remaining bytes
    let mut r = uncomp_size;
    let mut raw_count: usize = 0;
    let mut raw_count_pos: usize = 0;

    while r < size {
        let max_comp = (size - r).min(MAX_COMPRESSED_BYTES);
        if max_comp >= 2 {
            let mut best_len = 0usize;
            let mut best_ptr = 0usize;
            for (idx, &dist) in ptr_array.iter().enumerate() {
                if dist > r {
                    continue;
                }
                let src = r - dist;
                let mut cnt = 0usize;
                while cnt < max_comp && data[r + cnt] == data[src + cnt] {
                    cnt += 1;
                }
                if cnt > best_len {
                    best_len = cnt;
                    best_ptr = idx;
                }
            }
            if best_len > MIN_COMPRESSED_BYTES {
                if raw_count > 0 {
                    out[raw_count_pos] = (raw_count - 1) as u8;
                    raw_count = 0;
                }
                r += best_len;
                let len3 = best_len - 3;
                out.push(COMPRESSION_FLAG | (len3 & 0x7F) as u8);
                out.push((((len3 >> 1) & 0xC0) | (best_ptr & 0x3F)) as u8);
                continue;
            }
        }

        raw_count += 1;
        if raw_count == 1 {
            raw_count_pos = out.len();
            out.push(0);
        } else if raw_count == MAX_UNCOMPRESSED_BYTES {
            out[raw_count_pos] = 0x7F;
            raw_count = 0;
        }
        out.push(data[r]);
        r += 1;
    }

    if raw_count > 0 {
        out[raw_count_pos] = (raw_count - 1) as u8;
    }
    out
}
