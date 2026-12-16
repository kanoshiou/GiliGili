use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::Command,
    thread,
    time::Duration,
};

pub(super) fn serve(directory: &Path, size: &str) -> Result<String> {
    let video = directory.join(format!("{size}.mp4"));
    if !video.exists() {
        let temp = tempfile::tempdir_in(directory)?;
        let clip = temp.path().join("clip.mp4");
        let output = temp.path().join("video.mp4");
        let ffmpeg = || {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-nostdin", "-loglevel", "error"]);
            cmd
        };
        ensure!(
            ffmpeg()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size={size}:rate=30"),
                    "-t",
                    "2",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-threads",
                    "4",
                    "-g",
                    "60"
                ])
                .arg(&clip)
                .status()
                .context("请安装 ffmpeg")?
                .success(),
            "无法编码 {size} 测试片段"
        );
        ensure!(
            ffmpeg()
                .args(["-stream_loop", "14", "-i"])
                .arg(clip)
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=48000:cl=stereo",
                    "-t",
                    "30",
                    "-c:v",
                    "copy",
                    "-c:a",
                    "aac",
                    "-movflags",
                    "+faststart"
                ])
                .arg(&output)
                .status()?
                .success(),
            "无法生成 {size} 测试视频"
        );
        std::fs::rename(output, &video)?;
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/video.mp4", listener.local_addr()?);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = transfer(stream, &video);
        }
    });
    Ok(url)
}

fn transfer(mut stream: TcpStream, path: &Path) -> io::Result<()> {
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let mut request = BufReader::new((&stream).take(16384)).lines();
    if request.next().transpose()?.as_deref() != Some("GET /video.mp4 HTTP/1.1") {
        return Ok(());
    }
    let mut range = None;
    for line in request {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
            range = value.split_once('-').and_then(|(start, _)| start.parse::<u64>().ok());
        }
    }
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let offset = range.unwrap_or_default();
    if offset >= len {
        return write!(
            stream,
            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nConnection: close\r\n\r\n"
        );
    }
    if range.is_some() {
        file.seek(SeekFrom::Start(offset))?;
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {offset}-{}/{len}\r\n",
            len - 1
        )?;
    } else {
        write!(stream, "HTTP/1.1 200 OK\r\n")?;
    }
    write!(
        stream,
        "Content-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        len - offset
    )?;
    io::copy(&mut file, &mut stream)?;
    Ok(())
}
