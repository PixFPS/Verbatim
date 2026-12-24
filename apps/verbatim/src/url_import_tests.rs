//! Imports from stand-in servers on 127.0.0.1.
use super::*;
use std::io::Read;
use std::net::TcpListener;

/// Answers every request with the same head and body.
pub(crate) fn serve(head: String, body: Vec<u8>) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || for mut s in server.incoming().flatten() {
        let _ = s.read(&mut [0; 4096]);
        let _ = write!(s, "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = s.write_all(&body);
    });
    base
}

/// A public link can send the app to a service on this PC or the local network.
#[test]
fn a_redirect_does_not_reach_another_local_service() {
    let local = serve("200 OK\r\nContent-Type: application/octet-stream".into(), b"local service answer".to_vec());
    let public = serve(format!("302 Found\r\nLocation: {local}/admin?action=1"), vec![]);
    let dir = tempfile::tempdir().unwrap();
    let result = fetch(&format!("{public}/talk.mp3"), dir.path(), "");
    assert!(result.is_err(), "saved {:?}", result.map(|d| std::fs::read_to_string(&d.path).unwrap()));
}

/// Internet radio and hostile servers never end. There is no size limit and no Cancel.
#[test]
fn an_endless_link_stops_somewhere() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/live.mp3", server.local_addr().unwrap());
    let (stop, sent) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
    let (stopped, count) = (stop.clone(), sent.clone());
    std::thread::spawn(move || {
        let (mut s, _) = server.accept().unwrap();
        let _ = s.read(&mut [0; 4096]);
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n");
        let block = vec![0xAAu8; 1 << 20];
        while !stopped.load(Ordering::Relaxed) && count.load(Ordering::Relaxed) < 1 << 30 && s.write_all(&block).is_ok() {
            count.fetch_add(block.len() as u64, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().to_path_buf();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(fetch(&url, &dest, "").map(|_| ())); });
    // By how much came and not by the time it took, which says more about the PC. The server
    // itself ends after 1 GB.
    let result = rx.recv_timeout(Duration::from_secs(300));
    stop.store(true, Ordering::Relaxed);
    let mb = sent.load(Ordering::Relaxed) >> 20;
    let error = result.expect("still saving").expect_err("saved an endless file");
    assert!(error.to_string().contains("more space than the disk has left"), "{error:#}");
    assert!(mb < 512, "stopped only after {mb} MB");
}

#[test]
fn script_links_take_the_extension_from_the_content_type() {
    let base = serve("200 OK\r\nContent-Type: video/mp4".into(), b"not empty".to_vec());
    let dir = tempfile::tempdir().unwrap();
    let saved = fetch(&format!("{base}/download.php?id=7"), dir.path(), "").unwrap();
    assert_eq!(saved.path.file_name().unwrap(), "download.mp4");
}

/// A media file that is really an HLS playlist makes FFmpeg open whatever path it names.
/// Set TN_FFMPEG to an ffmpeg.exe.
#[test]
#[ignore = "needs TN_FFMPEG"]
fn an_imported_playlist_cannot_open_other_files() {
    let ffmpeg = std::env::var("TN_FFMPEG").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("private.ts");
    assert!(std::process::Command::new(&ffmpeg).args(["-v", "error", "-f", "lavfi", "-i", "sine=d=2", "-c:a", "aac", "-f", "mpegts"])
        .arg(&private).status().unwrap().success());
    let list = format!("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{}\n#EXT-X-ENDLIST\n", private.display().to_string().replace('\\', "/"));
    let base = serve("200 OK\r\nContent-Type: video/mp4".into(), list.into_bytes());
    let name = std::env::var("TN_NAME").unwrap_or("talk.m3u8".into());
    let saved = fetch(&format!("{base}/{name}"), dir.path(), "").unwrap();
    let audio = crate::audio::decode_audio_to_16k_mono(&saved.path, 0, &ffmpeg);
    assert!(audio.is_err(), "decoded {} samples from a file the link never contained", audio.unwrap().len());
}

/// Holds up: FFmpeg gets odd names as plain paths.
#[test]
#[ignore = "needs TN_FFMPEG"]
fn holds_odd_names_reach_ffmpeg_unchanged() {
    let ffmpeg = std::env::var("TN_FFMPEG").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut files = Vec::new();
    for name in ["-y.mkv", "%03d.mkv", "a & b ^ 'c' (1).mkv", "concat;x|y".split('|').next().unwrap(), "東京 é 👍🏽.mkv", "file,subfile,,start,0,end,9,,.mkv", "[0:a]=x.mkv", " lead.mkv"] {
        let path = dir.path().join(if name.ends_with(".mkv") { name.to_string() } else { format!("{name}.mkv") });
        assert!(std::process::Command::new(&ffmpeg).args(["-v", "error", "-f", "lavfi", "-i", "sine=d=1", "-f", "matroska"])
            .arg(&path).status().unwrap().success(), "{name}");
        let n = crate::audio::decode_audio_to_16k_mono(&path, 0, &ffmpeg).unwrap_or_else(|e| panic!("{name}: {e}")).len();
        assert!(n > 15_000, "{name}: {n}");
        files.push(path);
    }
    let joined = combine_files(std::path::Path::new(&ffmpeg), &files).unwrap();
    assert_eq!(crate::audio::probe_audio_tracks(&joined.path, &ffmpeg).len(), files.len());
}

#[test]
fn local_addresses_are_told_from_public_ones() {
    for ip in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "100.127.255.255", "0.0.0.0", "198.19.0.1", "192.0.0.8", "224.0.0.1",
        "255.255.255.255", "::1", "::", "fe80::1", "fc00::1", "fd12::1", "fec0::1", "ff02::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::127.0.0.1", "64:ff9b::7f00:1",
        "64:ff9b::a00:1", "64:ff9b:1::1", "2002:7f00:1::", "2002:c0a8:101::", "2001::1", "2001:db8::1", "::ffff:0:192.168.0.1"] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["1.1.1.1", "100.63.255.255", "100.128.0.1", "172.32.0.1", "192.0.1.1", "198.20.0.1", "2606:4700::1111", "2001:4860::8888", "::ffff:8.8.8.8", "64:ff9b::808:808", "2002:808:808::"] {
        assert!(is_public(ip.parse().unwrap()), "{ip}");
    }
    // Other spellings of 127.0.0.1.
    for url in ["http://2130706433/", "http://0x7f.1/", "http://127.1/", "http://[::ffff:7f00:1]/", "http://localhost./"] {
        let found = addresses(&Url::parse(url).unwrap()).unwrap_or_default();
        assert!(found.iter().all(|a| !is_public(a.ip())), "{url}: {found:?}");
    }
}

#[test]
fn a_typed_private_address_may_redirect_within_its_server() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || for mut s in server.incoming().flatten() {
        let mut buf = [0; 4096];
        let n = s.read(&mut buf).unwrap_or(0);
        let answer = if buf[..n].starts_with(b"GET /talk") { "302 Found\r\nLocation: /files/a%20b.ogg\r\nContent-Length: 0" } else { "200 OK\r\nContent-Length: 4" };
        let _ = write!(s, "HTTP/1.1 {answer}\r\nConnection: close\r\n\r\n");
        let _ = s.write_all(b"OggS");
    });
    let dir = tempfile::tempdir().unwrap();
    let saved = fetch(&format!("{base}/talk"), dir.path(), "").unwrap();
    assert_eq!(saved.path.file_name().unwrap(), "talk.ogg");
    let url = |s: &str| Url::parse(s).unwrap();
    assert!(same_server(&url("http://nas/a"), &url("https://nas/b")));
    for other in ["http://nas:81/", "http://router/", "https://nas:8443/"] {
        assert!(!same_server(&url("http://nas/"), &url(other)), "{other}");
    }
}

#[test]
fn a_file_larger_than_the_disk_is_refused_at_once() {
    let base = serve(format!("200 OK\r\nX: {}", "y"), vec![1; (64 << 20) + 1]);
    let dir = tempfile::tempdir().unwrap();
    let err = fetch(&format!("{base}/a.mp3"), dir.path(), "").unwrap_err().to_string();
    assert!(err.contains("space"), "{err}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(free_space(dir.path()) > 0);
}

#[test]
fn cancel_stops_a_silent_link() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a.mp3", server.local_addr().unwrap());
    let (reached_tx, reached) = mpsc::channel();
    std::thread::spawn(move || {
        let stream = server.accept().unwrap();
        reached_tx.send(stream).unwrap();
    });
    let import = Arc::new(Import::default());
    let (tx, rx) = mpsc::channel();
    let shared = import.clone();
    std::thread::spawn(move || {
        let dir = tempfile::tempdir().unwrap();
        let _ = tx.send(fetch_with(&url, dir.path(), "", &shared, 1000).is_err());
    });
    let _open = reached.recv().unwrap();
    import.cancel.store(true, Ordering::Relaxed);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
}

/// yt-dlp starts FFmpeg. Both must end, and neither may keep the folder in use.
#[cfg(windows)]
#[test]
fn cancel_ends_a_program_and_what_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let system = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
    let shell = |script: &str| {
        let mut cmd = program::command(&system.join("cmd.exe"), "").unwrap();
        cmd.args(["/c", script]).current_dir(dir.path());
        cmd
    };
    let import = Import::default();
    assert_eq!(run_until_canceled(shell("echo ERROR: no 1>&2"), &import, || false).unwrap().1.trim(), "ERROR: no");
    let started = std::time::Instant::now();
    let err = run_until_canceled(shell("ping -n 30 127.0.0.1 & ping -n 30 127.0.0.1"), &import, || true).unwrap_err();
    assert!(err.to_string().contains("full"), "{err}");
    import.cancel.store(true, Ordering::Relaxed);
    run_until_canceled(shell("ping -n 30 127.0.0.1 & ping -n 30 127.0.0.1"), &import, || false).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(10));
    // A process still running in it would hold the folder.
    let path = dir.path().to_path_buf();
    let _ = fs::remove_dir_all(&path);
    assert!(!path.exists());
}

#[test]
fn leftovers_go_but_files_for_a_retry_stay() {
    let dir = tempfile::tempdir().unwrap();
    for name in [".tmpAbCdEf", ".tmpUsed12", "mine"] {
        fs::create_dir(dir.path().join(name)).unwrap();
        fs::write(dir.path().join(name).join("talk.mp3"), "x").unwrap();
    }
    let needed = dir.path().join(".tmpUsed12").join("talk.mp3");
    remove_leftovers(dir.path(), &[&needed]);
    let mut left: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, [".tmpUsed12", "mine"]);
}

/// Behind a proxy, only the proxy can look some names up. Where such a redirect leads can't be
/// checked. The stand-in proxy answers for every address.
#[test]
#[ignore = "sets HTTP_PROXY: run alone"]
fn a_redirect_to_a_name_only_the_proxy_knows_is_refused() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    std::env::set_var("HTTP_PROXY", format!("http://{}", proxy.local_addr().unwrap()));
    let asked: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let seen = asked.clone();
    std::thread::spawn(move || for mut s in proxy.incoming().flatten() {
        let mut head = [0; 4096];
        let n = s.read(&mut head).unwrap_or(0);
        let url = String::from_utf8_lossy(&head[..n]).split(' ').nth(1).unwrap_or("").to_string();
        let answer = match url.as_str() {
            "http://talks.invalid/moved.mp3" => "302 Found\r\nLocation: /talk.mp3\r\nContent-Length: 0\r\n\r\n",
            "http://talks.invalid/away.mp3" => "302 Found\r\nLocation: http://intranet.invalid/admin\r\nContent-Length: 0\r\n\r\n",
            "http://example.invalid/a.mp3" => "302 Found\r\nLocation: http://www.example.invalid/b.mp3\r\nContent-Length: 0\r\n\r\n",
            "http://www.example.invalid/c.mp3" => "302 Found\r\nLocation: http://example.invalid/d.mp3\r\nContent-Length: 0\r\n\r\n",
            "http://www.example.invalid/evil.mp3" => "302 Found\r\nLocation: http://www.example.invalid.evil.test/x.mp3\r\nContent-Length: 0\r\n\r\n",
            _ => "200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 5\r\n\r\nsound",
        };
        seen.lock().unwrap().push(url);
        let _ = write!(s, "HTTP/1.1 {answer}");
    });
    let dir = tempfile::tempdir().unwrap();
    // What someone typed stays allowed, also when it moves on the same server.
    fetch("http://talks.invalid/talk.mp3", dir.path(), "").unwrap();
    fetch("http://talks.invalid/moved.mp3", dir.path(), "").unwrap();
    // Or to the same name with or without "www.".
    fetch("http://example.invalid/a.mp3", dir.path(), "").unwrap();
    fetch("http://www.example.invalid/c.mp3", dir.path(), "").unwrap();
    let error = fetch("http://www.example.invalid/evil.mp3", dir.path(), "").map(|d| d.path).unwrap_err().to_string();
    assert!(error.contains("evil.test") && error.contains("Open the link in a browser and paste the final address"), "{error}");
    let error = fetch("http://talks.invalid/away.mp3", dir.path(), "").map(|d| d.path).unwrap_err().to_string();
    assert!(error.contains("intranet.invalid"), "{error}");
    assert!(!asked.lock().unwrap().iter().any(|url| url.contains("intranet") || url.contains("evil.test")), "a refused server was asked");
}

#[test]
fn only_a_leading_www_may_differ() {
    let same = |typed: &str, next: &str| same_but_www(&Url::parse(typed).unwrap(), &Url::parse(next).unwrap());
    for (typed, next) in [
        ("http://example.com/a", "http://www.example.com/b"), ("https://www.example.com/", "https://example.com/"),
        ("http://example.com/", "https://WWW.example.com/"), ("http://example.com:8080/", "http://www.example.com:8080/"),
        ("http://example.com:8080/", "https://www.example.com/"),
    ] {
        assert!(same(typed, next), "{typed} to {next}");
    }
    for next in [
        "https://www.example.com.evil.test/", "https://evil.test/www.example.com", "https://wwwexample.com/", "https://cdn.example.com/",
        "https://www.www.example.com/", "https://www.example.com:8443/", "http://www.example.com/", "https://www.example.com@evil.test/",
    ] {
        assert!(!same("https://example.com/", next), "{next}");
    }
    assert!(!same("https://www.example.com/", "https://example.com.evil.test/"));
}
