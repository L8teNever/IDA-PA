use std::io::{self, BufWriter, Read, Write};

fn read_exact_or_eof(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut read = 0;
    while read < buf.len() {
        match r.read(&mut buf[read..]) {
            Ok(0) => {
                if read == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated"));
            }
            Ok(n) => read += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut r = stdin.lock();
    let mut w = BufWriter::new(stdout.lock());
    let mut hdr = [0u8; 5]; // [op: u8, len: u32 LE]

    while read_exact_or_eof(&mut r, &mut hdr)? {
        let op = hdr[0];
        let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        let mut payload = vec![0u8; len];
        if len > 0 && !read_exact_or_eof(&mut r, &mut payload)? {
            break;
        }
        let res = match op {
            1 => ida_stats::compute_from_wire(&payload),
            2 => ida_stats::overview_from_wire(&payload),
            _ => None,
        };
        match res {
            Some(out) => {
                w.write_all(&[1u8])?;
                w.write_all(&(out.len() as u32).to_le_bytes())?;
                w.write_all(&out)?;
            }
            None => {
                w.write_all(&[0u8, 0, 0, 0, 0])?;
            }
        }
        w.flush()?;
    }
    Ok(())
}
