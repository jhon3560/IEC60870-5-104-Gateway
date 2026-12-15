//! Influx 行协议**落盘缓冲**(仅在后端不可用/内存积压时落盘)。
//!
//! 目的:Influx 宕机或本进程重启时,已经采样到的点不再"内存里丢一大片",而是落到
//! 本地磁盘,后端恢复后按序补发。
//!
//! 目录布局(`dir/`):
//! ```text
//!   seg_0000000001.lp    一行一条 Influx line protocol(UTF-8),按段滚动
//!   seg_0000000002.lp
//!   cursor               已确认位置: "<段号> <该段内字节偏移>"
//! ```
//!
//! 语义:
//! - `append()` 追加到最新段,段满滚动;总量超过上限时**丢最旧段**并累加 `dropped_lines`;
//! - `peek_batch(n)` 从游标开始读最多 n 行(跨段),返回行与"读到哪里"的新游标;
//! - `ack(cursor)` 成功发走后推进游标并删除已完全确认的旧段;
//! - 新实例(进程重启)打开同一目录时,从 `cursor` 续传。
//!
//! 只在"发送失败/积压"时落盘(不是全量写前日志),所以正常路径没有额外磁盘 I/O;
//! 代价是"崩溃恰好发生在内存里那一批尚未落盘时"会丢那一批 —— 这是本轮明确选择的折中。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 通用按行落盘缓冲(与协议无关): Influx 行协议用它, MQTT 的 `{"t":..,"p":..}` JSON 行
/// 也复用同一实现(见 scada_mqtt.rs)。
pub type LineSpool = InfluxSpool;

/// 已确认位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpoolCursor {
    pub seq: u64,
    pub offset: u64,
}

/// Influx 落盘缓冲。
pub struct InfluxSpool {
    dir: PathBuf,
    seg_max_bytes: u64,
    total_max_bytes: u64,
    dropped_lines: AtomicU64,
}

impl InfluxSpool {
    pub fn new(dir: PathBuf, seg_max_bytes: u64, total_max_bytes: u64) -> Self {
        Self {
            dir,
            seg_max_bytes: seg_max_bytes.max(1024),
            total_max_bytes: total_max_bytes.max(seg_max_bytes.max(1024)),
            dropped_lines: AtomicU64::new(0),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 因超过容量上限被淘汰的行数(累计)。
    pub fn dropped_lines(&self) -> u64 {
        self.dropped_lines.load(Ordering::Relaxed)
    }

    fn seg_path(&self, seq: u64) -> PathBuf {
        self.dir.join(format!("seg_{seq:010}.lp"))
    }

    fn cursor_path(&self) -> PathBuf {
        self.dir.join("cursor")
    }

    /// 列出所有段 (seq, path, size), 按 seq 升序。
    fn segments(&self) -> io::Result<Vec<(u64, PathBuf, u64)>> {
        let mut out = Vec::new();
        let rd = match fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for ent in rd {
            let ent = ent?;
            let name = ent.file_name().to_string_lossy().to_string();
            if let Some(rest) = name.strip_prefix("seg_").and_then(|s| s.strip_suffix(".lp")) {
                if let Ok(seq) = rest.parse::<u64>() {
                    let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push((seq, ent.path(), size));
                }
            }
        }
        out.sort_by_key(|(seq, _, _)| *seq);
        Ok(out)
    }

    /// 读当前游标(不存在 → (0,0))。
    pub fn read_cursor(&self) -> io::Result<SpoolCursor> {
        match fs::read_to_string(self.cursor_path()) {
            Ok(s) => {
                let mut it = s.split_whitespace();
                let seq = it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let offset = it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                Ok(SpoolCursor { seq, offset })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(SpoolCursor { seq: 0, offset: 0 }),
            Err(e) => Err(e),
        }
    }

    /// 原子写游标(tmp + rename)。
    fn write_cursor(&self, c: SpoolCursor) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join("cursor.tmp");
        {
            let mut f = File::create(&tmp)?;
            writeln!(f, "{} {}", c.seq, c.offset)?;
            f.sync_all().ok();
        }
        fs::rename(&tmp, self.cursor_path())
    }

    /// 追加一批行到磁盘(必要时滚动新段;超总量上限淘汰最旧段)。
    pub fn append(&self, lines: &[String]) -> io::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let segs = self.segments()?;
        // 选当前段:最后一个;若不存在或已满 → 新开一段。
        let (seq, mut size) = match segs.last() {
            Some((seq, _, size)) if *size < self.seg_max_bytes => (*seq, *size),
            Some((seq, _, _)) => (seq + 1, 0),
            None => {
                // 全新:段号从游标之后开始,避免与历史游标冲突。
                let c = self.read_cursor()?;
                (c.seq.max(1), 0)
            }
        };
        {
            let path = self.seg_path(seq);
            let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
            for l in lines {
                f.write_all(l.as_bytes())?;
                f.write_all(b"\n")?;
                size += l.len() as u64 + 1;
            }
            f.flush().ok();
        }
        self.enforce_cap()?;
        Ok(())
    }

    /// 超总量上限 → 删最旧段(不动当前正在写的段)并统计被丢的行数。
    fn enforce_cap(&self) -> io::Result<()> {
        let segs = self.segments()?;
        let mut total: u64 = segs.iter().map(|(_, _, s)| *s).sum();
        let mut idx = 0usize;
        while total > self.total_max_bytes && idx + 1 < segs.len() {
            let (seq, path, size) = &segs[idx];
            // 统计被丢掉的行数
            let n = count_lines(path).unwrap_or(0);
            self.dropped_lines.fetch_add(n as u64, Ordering::Relaxed);
            let _ = fs::remove_file(path);
            total = total.saturating_sub(*size);
            // 游标若落在被删段之前/之中, 前移到下一个段首
            if let Ok(c) = self.read_cursor() {
                if c.seq <= *seq {
                    let next_seq = segs[idx + 1].0;
                    let _ = self.write_cursor(SpoolCursor { seq: next_seq, offset: 0 });
                }
            }
            idx += 1;
        }
        Ok(())
    }

    /// 磁盘上待发送的 (行数, 字节数) 估算。
    pub fn pending(&self) -> io::Result<(usize, u64)> {
        let segs = self.segments()?;
        if segs.is_empty() {
            return Ok((0, 0));
        }
        let c = self.read_cursor()?;
        let mut lines = 0usize;
        let mut bytes = 0u64;
        for (seq, path, size) in &segs {
            if *seq < c.seq {
                continue; // 已确认
            }
            let skip = if *seq == c.seq { c.offset.min(*size) } else { 0 };
            bytes += size.saturating_sub(skip);
            lines += count_lines_from(path, skip).unwrap_or(0);
        }
        Ok((lines, bytes))
    }

    /// 是否没有任何待发送数据。
    pub fn is_empty(&self) -> bool {
        match self.pending() {
            Ok((n, _)) => n == 0,
            Err(_) => true,
        }
    }

    /// 从游标开始读最多 `max_lines` 行(可跨段)。
    /// 返回 (行, 新游标;没有任何可读数据时为 None)。
    pub fn peek_batch(&self, max_lines: usize) -> io::Result<(Vec<String>, Option<SpoolCursor>)> {
        let mut out = Vec::new();
        if max_lines == 0 {
            return Ok((out, None));
        }
        let segs = self.segments()?;
        if segs.is_empty() {
            return Ok((out, None));
        }
        let mut cursor = self.read_cursor()?;
        // 游标指向的段已不存在(被淘汰/被删) → 从现存最旧段开头读起。
        if !segs.iter().any(|(seq, _, _)| *seq == cursor.seq) {
            let (first_seq, _, _) = segs[0];
            if cursor.seq < first_seq {
                cursor = SpoolCursor { seq: first_seq, offset: 0 };
            } else {
                // 游标比所有段都新 → 无数据
                return Ok((out, None));
            }
        }
        let mut new_cursor = cursor;
        for (seq, path, size) in &segs {
            if *seq < cursor.seq {
                continue;
            }
            let mut f = match File::open(path) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let start = if *seq == cursor.seq { cursor.offset.min(*size) } else { 0 };
            if f.seek(SeekFrom::Start(start)).is_err() {
                continue;
            }
            let mut rd = BufReader::new(f);
            let mut consumed = start;
            let mut line = String::new();
            loop {
                line.clear();
                let n = rd.read_line(&mut line)?;
                if n == 0 {
                    break;
                }
                if !line.ends_with('\n') {
                    // 半写行(崩溃残留):不再当有效行,留在段尾不再读。
                    break;
                }
                out.push(line.trim_end_matches('\n').to_string());
                consumed += n as u64;
                new_cursor = SpoolCursor { seq: *seq, offset: consumed };
                if out.len() >= max_lines {
                    return Ok((out, Some(new_cursor)));
                }
            }
        }
        if out.is_empty() {
            Ok((out, None))
        } else {
            Ok((out, Some(new_cursor)))
        }
    }

    /// 确认游标之前的行已发送成功:推进游标 + 删除完全确认的旧段。
    pub fn ack(&self, cursor: SpoolCursor) -> io::Result<()> {
        self.write_cursor(cursor)?;
        let segs = self.segments()?;
        for (seq, path, size) in &segs {
            let fully_acked = *seq < cursor.seq || (*seq == cursor.seq && cursor.offset >= *size);
            // 若游标已到该段末尾且还有后续段(或它是最后一个且已读完),删掉它能避免空段堆积。
            if fully_acked && *seq < cursor.seq {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }
}

fn count_lines(path: &Path) -> io::Result<usize> {
    count_lines_from(path, 0)
}

fn count_lines_from(path: &Path, skip: u64) -> io::Result<usize> {
    let mut f = File::open(path)?;
    if skip > 0 {
        f.seek(SeekFrom::Start(skip))?;
    }
    let mut rd = BufReader::new(f);
    let mut n = 0usize;
    let mut buf = [0u8; 8192];
    loop {
        let k = rd.read(&mut buf)?;
        if k == 0 {
            break;
        }
        n += buf[..k].iter().filter(|b| **b == b'\n').count();
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("iec104_spool_test_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn append_peek_ack_roundtrip() {
        let d = tmpdir("basic");
        let sp = InfluxSpool::new(d.clone(), 1024 * 1024, 4 * 1024 * 1024);
        assert!(sp.is_empty());
        sp.append(&lines(&["a value=1", "b value=2"])).unwrap();
        let (got, cur) = sp.peek_batch(10).unwrap();
        assert_eq!(got, lines(&["a value=1", "b value=2"]));
        let cur = cur.unwrap();
        sp.ack(cur).unwrap();
        assert!(sp.is_empty(), "ack 全部后应为空");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cursor_persists_across_instances() {
        let d = tmpdir("persist");
        {
            let sp = InfluxSpool::new(d.clone(), 1024 * 1024, 4 * 1024 * 1024);
            sp.append(&lines(&["l1 value=1", "l2 value=2"])).unwrap();
            let (_got, cur) = sp.peek_batch(1).unwrap();
            sp.ack(cur.unwrap()).unwrap(); // 只确认第 1 行
        }
        // "重启":新实例从游标续传, 只剩第 2 行
        let sp2 = InfluxSpool::new(d.clone(), 1024 * 1024, 4 * 1024 * 1024);
        let (got, cur) = sp2.peek_batch(10).unwrap();
        assert_eq!(got, lines(&["l2 value=2"]), "重启后应从游标继续");
        sp2.ack(cur.unwrap()).unwrap();
        assert!(sp2.is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn rolls_segments_and_reads_across_them() {
        let d = tmpdir("roll");
        // 段上限很小(1KB 下限) → 多行必然触发滚动
        let sp = InfluxSpool::new(d.clone(), 1024, 1024 * 1024);
        let mut all = Vec::new();
        for i in 0..300 {
            let l = format!("m,t=i{} v={}", i, i);
            sp.append(&lines(&[l.as_str()])).unwrap();
            all.push(l);
        }
        let segs = sp.segments().unwrap();
        assert!(segs.len() >= 2, "应滚动出多个段, 实际 {}", segs.len());
        let (first, cur) = sp.peek_batch(200).unwrap();
        assert_eq!(first.len(), 200);
        sp.ack(cur.unwrap()).unwrap();
        let (rest, cur2) = sp.peek_batch(1000).unwrap();
        assert_eq!(rest.len(), 100, "剩余行数应正确(跨段读)");
        sp.ack(cur2.unwrap()).unwrap();
        assert!(sp.is_empty());
        // 全量顺序一致
        let joined: Vec<String> = first.into_iter().chain(rest).collect();
        assert_eq!(joined, all);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cap_evicts_oldest_segments_and_counts_dropped() {
        let d = tmpdir("cap");
        // 总量上限 2048, 段上限 1024
        let sp = InfluxSpool::new(d.clone(), 1024, 2048);
        for i in 0..200 {
            sp.append(&lines(&[format!("m v={:04}xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", i).as_str()])).unwrap();
        }
        let segs = sp.segments().unwrap();
        let total: u64 = segs.iter().map(|(_, _, s)| *s).sum();
        assert!(total <= 2048 + 1024, "总量应被上限约束: {total}");
        assert!(sp.dropped_lines() > 0, "超过上限应淘汰最旧段并计数: {}", sp.dropped_lines());
        // 读出的应是最新的一段数据(最旧行已被淘汰)
        let (got, cur) = sp.peek_batch(10_000).unwrap();
        assert!(!got.is_empty());
        assert!(!got[0].contains("value=0000"), "最旧行应已淘汰, 实际首行 {}", got[0]);
        sp.ack(cur.unwrap()).unwrap();
        assert!(sp.is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn partial_line_at_tail_is_not_returned() {
        let d = tmpdir("partial");
        let sp = InfluxSpool::new(d.clone(), 1024 * 1024, 1024 * 1024);
        sp.append(&lines(&["good value=1"])).unwrap();
        // 手工追加一个没有换行的残行(模拟崩溃半写)
        let seg = sp.segments().unwrap()[0].1.clone();
        {
            let mut f = OpenOptions::new().append(true).open(&seg).unwrap();
            f.write_all(b"half value=2").unwrap();
        }
        let (got, _cur) = sp.peek_batch(10).unwrap();
        assert_eq!(got, lines(&["good value=1"]), "残行不得被当成有效行");
        let _ = fs::remove_dir_all(&d);
    }
}
