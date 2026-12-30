//! Chrome 非隔行 8 位 RGB/RGBA 截图的无损优化。

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) async fn optimize(original: Vec<u8>) -> Vec<u8> {
    original
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) async fn optimize(original: Vec<u8>) -> Vec<u8> {
    use std::time::Duration;
    use tokio::sync::Semaphore;

    // 繁忙时直接保留原图。超时后台任务持有许可直至结束，避免并发截图挤占内存。
    static SLOT: Semaphore = Semaphore::const_new(1);
    if original.len() > 8 * 1024 * 1024 {
        return original;
    }
    let Ok(permit) = SLOT.try_acquire() else {
        return original;
    };
    let input = original.clone();
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        encoder::smaller(&input)
    });
    match tokio::time::timeout(Duration::from_millis(200), job).await {
        Ok(Ok(Some(output))) => output,
        _ => original,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod encoder {
    use libc::{c_int, c_uint, c_ulong};
    use std::sync::OnceLock;

    type Uncompress = unsafe extern "C" fn(*mut u8, *mut c_ulong, *const u8, *mut c_ulong) -> c_int;
    type Compress = unsafe extern "C" fn(*mut u8, *mut c_ulong, *const u8, c_ulong, c_int) -> c_int;
    type Crc = unsafe extern "C" fn(c_ulong, *const u8, c_uint) -> c_ulong;

    struct Zlib {
        uncompress: Uncompress,
        compress: Compress,
        crc: Crc,
    }

    impl Zlib {
        // 系统 zlib 可能缺少 uncompress2。成功时保持句柄常驻，保证函数指针有效。
        fn load() -> Option<Self> {
            #[cfg(target_os = "macos")]
            let name = c"/usr/lib/libz.1.dylib";
            #[cfg(target_os = "linux")]
            let name = c"libz.so.1";
            // 安全性：签名与 zlib.h 一致，检查所有动态符号非空后才转换为函数指针。
            unsafe {
                let handle = libc::dlopen(name.as_ptr(), libc::RTLD_LOCAL | libc::RTLD_NOW);
                if handle.is_null() {
                    return None;
                }
                let inflate = libc::dlsym(handle, c"uncompress2".as_ptr());
                let deflate = libc::dlsym(handle, c"compress2".as_ptr());
                let crc = libc::dlsym(handle, c"crc32".as_ptr());
                if inflate.is_null() || deflate.is_null() || crc.is_null() {
                    libc::dlclose(handle);
                    return None;
                }
                Some(Self {
                    uncompress: std::mem::transmute::<*mut libc::c_void, Uncompress>(inflate),
                    compress: std::mem::transmute::<*mut libc::c_void, Compress>(deflate),
                    crc: std::mem::transmute::<*mut libc::c_void, Crc>(crc),
                })
            }
        }

        fn inflate(&self, src: &[u8], size: usize) -> Option<Vec<u8>> {
            let mut out = vec![0; size];
            let mut len = size as c_ulong;
            let mut used = src.len() as c_ulong;
            // 安全性：两个缓冲区有效且不重叠，容量与传入长度一致。
            let status =
                unsafe { (self.uncompress)(out.as_mut_ptr(), &mut len, src.as_ptr(), &mut used) };
            (status == 0 && len as usize == size && used as usize == src.len()).then_some(out)
        }

        fn deflate(&self, src: &[u8], capacity: usize) -> Option<Vec<u8>> {
            let mut out = vec![0; capacity];
            let mut len = capacity as c_ulong;
            // 安全性：缓冲区容量已验证，空间不足说明无法进一步减小原图。
            let status = unsafe {
                (self.compress)(
                    out.as_mut_ptr(),
                    &mut len,
                    src.as_ptr(),
                    src.len() as c_ulong,
                    5,
                )
            };
            if status != 0 {
                return None;
            }
            out.truncate(len as usize);
            Some(out)
        }

        fn crc(&self, data: &[u8]) -> [u8; 4] {
            // 安全性：输入长度已限制在 c_uint 能表示的范围。
            unsafe { ((self.crc)(0, data.as_ptr(), data.len() as c_uint) as u32).to_be_bytes() }
        }
    }

    fn paeth(a: u8, b: u8, c: u8) -> u8 {
        let x = a as i16 - c as i16;
        let y = b as i16 - c as i16;
        let diagonal = (x + y).abs();
        if y.abs() <= x.abs() && y.abs() <= diagonal {
            a
        } else if x.abs() <= diagonal {
            b
        } else {
            c
        }
    }

    // 恢复全部通道（含透明像素的 RGB），保留行前缀并改为 PNG 的 0 号过滤器。
    fn unfilter(raw: &mut [u8], stride: usize, channels: usize) -> Option<()> {
        let mut above: &[u8] = &[];
        for row in raw.chunks_exact_mut(stride) {
            let (filter, pixels) = row.split_first_mut()?;
            if *filter > 4 {
                return None;
            }
            if *filter != 0 {
                for i in 0..pixels.len() {
                    let left = if i >= channels {
                        pixels[i - channels]
                    } else {
                        0
                    };
                    let up = above.get(i).copied().unwrap_or(0);
                    let predictor = match *filter {
                        1 => left,
                        2 => up,
                        3 => ((left as u16 + up as u16) / 2) as u8,
                        _ => paeth(
                            left,
                            up,
                            above.get(i.wrapping_sub(channels)).copied().unwrap_or(0),
                        ),
                    };
                    pixels[i] = pixels[i].wrapping_add(predictor);
                }
                *filter = 0;
            }
            above = pixels;
        }
        Some(())
    }

    fn number(bytes: &[u8]) -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize)
    }

    pub(super) fn smaller(png: &[u8]) -> Option<Vec<u8>> {
        static LIB: OnceLock<Option<Zlib>> = OnceLock::new();
        let z = LIB.get_or_init(Zlib::load).as_ref()?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.get(12..16)? != b"IHDR" {
            return None;
        }
        let header = png.get(16..29)?;
        let (width, height) = (number(header)?, number(&header[4..])?);
        let channels = match header[8..] {
            [8, 2, 0, 0, 0] => 3,
            [8, 6, 0, 0, 0] => 4,
            _ => return None,
        };
        let stride = width.checked_mul(channels)?.checked_add(1)?;
        let size = stride.checked_mul(height)?;
        if width == 0 || height == 0 || size > 32 * 1024 * 1024 {
            return None;
        }

        let mut offset = 8;
        let mut start = None;
        let mut end = 0;
        let mut compressed = Vec::new();
        loop {
            let chunk = png.get(offset..)?;
            let len = number(chunk)?;
            let chunk_size = len.checked_add(12)?;
            let body = chunk.get(4..chunk_size - 4)?;
            if z.crc(body) != chunk.get(chunk_size - 4..chunk_size)? {
                return None;
            }
            let next = offset + chunk_size;
            match &body[..4] {
                b"IHDR" if offset == 8 && len == 13 => (),
                b"IDAT" if start.is_none() || offset == end => {
                    start.get_or_insert(offset);
                    end = next;
                    compressed.extend_from_slice(&body[4..]);
                }
                b"IEND" if len == 0 && next == png.len() => break,
                b"acTL" | b"fcTL" | b"fdAT" => return None,
                kind if kind[0].is_ascii_lowercase() => (),
                _ => return None,
            }
            offset = next;
        }
        let start = start?;
        // 难以压缩的大图成本高、收益低，跳过重编码。
        if size >= 1024 * 1024 && compressed.len() * 10 >= size * 9 {
            return None;
        }
        let mut raw = z.inflate(&compressed, size)?;
        drop(compressed);
        unfilter(&mut raw, stride, channels)?;
        let encoded = z.deflate(&raw, (end - start).checked_sub(13)?)?;
        if z.inflate(&encoded, size)? != raw {
            return None;
        }
        let mut out = Vec::with_capacity(png.len());
        out.extend_from_slice(&png[..start]);
        out.extend_from_slice(&(encoded.len() as u32).to_be_bytes());
        out.extend_from_slice(b"IDAT");
        out.extend_from_slice(&encoded);
        out.extend_from_slice(&z.crc(&out[start + 4..]));
        out.extend_from_slice(&png[end..]);
        (out.len() < png.len()).then_some(out)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn chunk(png: &mut Vec<u8>, z: &Zlib, kind: &[u8; 4], data: &[u8]) {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let start = png.len();
            png.extend_from_slice(kind);
            png.extend_from_slice(data);
            png.extend_from_slice(&z.crc(&png[start..]));
        }

        fn fixture(z: &Zlib, raw: &[u8]) -> Vec<u8> {
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            chunk(
                &mut png,
                z,
                b"IHDR",
                &[0, 0, 0, 2, 0, 0, 0, 5, 8, 6, 0, 0, 0],
            );
            chunk(&mut png, z, b"sRGB", &[0]);
            let data = z.deflate(raw, 256).unwrap();
            for part in data.chunks(3) {
                chunk(&mut png, z, b"IDAT", part);
            }
            chunk(&mut png, z, b"tEXt", b"source\0test");
            chunk(&mut png, z, b"IEND", &[]);
            png
        }

        #[test]
        fn rgb_paeth_edges_and_ties() {
            // 第一行没有上方邻居，第二行末像素依次覆盖左上、左、上三种预测。
            let mut rows = [4, 100, 100, 100, 50, 10, 20, 4, 206, 236, 246, 1, 2, 3];
            unfilter(&mut rows, 7, 3).unwrap();
            assert_eq!(
                rows,
                [0, 100, 100, 100, 150, 110, 120, 0, 50, 80, 90, 101, 82, 123]
            );
        }

        #[test]
        fn rgba_all_filters_preserve_pixels_and_ancillary_chunks() {
            let Some(z) = Zlib::load() else { return };
            let original = fixture(
                &z,
                &[
                    0, 10, 20, 30, 0, 255, 1, 2, 255, 1, 10, 20, 30, 0, 245, 237, 228, 255, 2, 0,
                    0, 0, 0, 0, 0, 0, 0, 3, 5, 10, 15, 0, 123, 247, 242, 128, 4, 0, 0, 0, 0, 0, 0,
                    0, 0,
                ],
            );
            let output = smaller(&original).unwrap();
            assert!(output.len() < original.len());
            let start = 33 + 13;
            assert_eq!(&output[..start], &original[..start]);
            let end = start + 8 + number(&output[start..]).unwrap();
            assert_eq!(&output[start + 4..start + 8], b"IDAT");
            assert_eq!(z.crc(&output[start + 4..end]), &output[end..end + 4]);
            assert!(original.ends_with(&output[end + 4..]));
            assert_eq!(
                z.inflate(&output[start + 8..end], 45).unwrap(),
                [0, 10, 20, 30, 0, 255, 1, 2, 255].repeat(5)
            );
            assert!(smaller(&output).is_none());
        }

        #[tokio::test]
        async fn invalid_data_returns_original() {
            let Some(z) = Zlib::load() else { return };
            let mut bad_crc = fixture(&z, &[0; 45]);
            bad_crc[30] ^= 1;
            let mut truncated = fixture(&z, &[0; 45]);
            truncated.pop();
            for input in [
                bad_crc,
                truncated,
                fixture(&z, &[5; 45]),
                fixture(&z, &[0; 44]),
                fixture(&z, &[0; 46]),
            ] {
                assert_eq!(super::super::optimize(input.clone()).await, input);
            }
        }
    }
}
