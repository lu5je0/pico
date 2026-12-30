//! Synchronous JNI bridge. Never retain a Java array or a callback after return.
use super::*;
use std::ffi::c_void;

type Callback = extern "C" fn(*mut c_void, i32, usize, *mut u8, usize, u64, i64, u64) -> i32;
#[derive(Clone, Copy)]
struct Bridge(*mut c_void, Callback);
impl Bridge {
    fn call(&self, op: i32, i: usize, buf: *mut u8, n: usize) -> io::Result<usize> {
        let count = (self.1)(self.0, op, i, buf, n.min(BLOCK), 0, -1, 0);
        check(
            count >= 0 && count as usize <= n.min(BLOCK),
            "读取剪贴板或传输文件失败",
        )?;
        Ok(count as usize)
    }
}
impl Source for Bridge {
    fn read(&mut self, i: usize, buf: &mut [u8]) -> io::Result<usize> {
        self.call(1, i, buf.as_mut_ptr(), buf.len())
    }
    fn cancelled(&self) -> bool {
        (self.1)(self.0, 4, 0, std::ptr::null_mut(), 0, 0, -1, 0) != 0
    }
    fn progress(&mut self, i: usize, done: u64, total: Option<u64>, speed: u64) {
        (self.1)(
            self.0,
            5,
            i,
            std::ptr::null_mut(),
            0,
            done,
            total.and_then(|t| i64::try_from(t).ok()).unwrap_or(-1),
            speed,
        );
    }
}
impl Read for Bridge {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.call(2, 0, buf.as_mut_ptr(), buf.len())
    }
}
impl Write for Bridge {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.call(3, 0, buf.as_ptr().cast_mut(), buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.call(6, 0, std::ptr::null_mut(), 0).map(drop)
    }
}

/// Authenticated Termux helper owns the private directory until the final ACK.
/// EOF or an invalid packet rolls the entire batch back.
struct Termux<T>(T);
impl<T: Read + Write> Termux<T> {
    fn chunk(&mut self, data: &[u8]) -> io::Result<()> {
        self.0.write_all(&(data.len() as u16).to_be_bytes())?;
        self.0.write_all(data)
    }
    fn ack(&mut self) -> io::Result<()> {
        self.chunk(&[])?;
        self.0.flush()?;
        let mut ack = [0];
        self.0.read_exact(&mut ack)?;
        check(ack == [b'K'], "Termux 写入失败")
    }
}
impl<T: Read + Write> Sink for Termux<T> {
    fn begin(&mut self) -> io::Result<String> {
        self.0.write_all(&[b'P', 0, 0, 0, 0, 0, 0, 0, 0])?;
        self.0.flush()?;
        let mut n = [0; 2];
        self.0.read_exact(&mut n)?;
        let size = u16::from_be_bytes(n) as usize;
        check((1..=512).contains(&size), "Termux 路径过长")?;
        let mut dir = vec![0; size];
        self.0.read_exact(&mut dir)?;
        let dir = String::from_utf8(dir).map_err(io::Error::other)?;
        check(
            dir.starts_with('/')
                && !dir.contains("..")
                && dir
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)),
            "Termux 路径无效",
        )?;
        Ok(dir)
    }
    fn open(&mut self, path: &str) -> io::Result<()> {
        self.chunk(path.rsplit('/').next().unwrap().as_bytes())
    }
    fn write_block(&mut self, offset: u64, data: &[u8]) -> io::Result<u64> {
        self.chunk(data)?;
        Ok(offset + data.len() as u64)
    }
    fn close(&mut self) -> io::Result<()> {
        self.ack()
    }
    fn finish(&mut self) -> io::Result<()> {
        self.ack()
    }
    fn rollback(&mut self, _: &str, _: &[String]) {}
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pico_paste(
    json: *const u8,
    len: usize,
    local: u8,
    ctx: *mut c_void,
    call: Callback,
) {
    let mut host = Bridge(ctx, call);
    let result = (|| {
        check(!json.is_null() && len <= 131072, "剪贴板元数据过长")?;
        let items: Vec<Item> =
            serde_json::from_slice(unsafe { std::slice::from_raw_parts(json, len) })
                .map_err(io::Error::other)?;
        let channel = host;
        if local != 0 {
            batch(&items, &mut host, Termux(channel))
        } else {
            upload(&items, &mut host, channel)
        }
    })();
    let (op, s) = match result {
        Ok(s) => (7, s),
        Err(e) => (8, e.to_string()),
    };
    let _ = host.call(op, 0, s.as_ptr().cast_mut(), s.len());
}
