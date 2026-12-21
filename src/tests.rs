use super::*;
use wry::http::Request;

fn pattern(seed: u8, offset: u64, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| {
            let pos = offset + i as u64;
            (pos as u8)
                .wrapping_mul(37)
                .wrapping_add(seed.wrapping_mul(101))
                ^ ((pos >> 8) as u8).wrapping_mul(11)
        })
        .collect()
}

/// Write a minimal valid `.rboard` directly while streaming the payload, so
/// large-scene tests do not have to hold the archive in memory.
fn write_pattern_board(path: &Path, assets: &[(&str, &str, u64)], seeds: &[u8]) -> Result<()> {
    use std::io::{BufWriter, Write};
    assert_eq!(assets.len(), seeds.len());
    let infos: Vec<Info> = assets
        .iter()
        .enumerate()
        .map(|(index, (name, ext, size))| Info {
            id: index as u64 + 1,
            name: (*name).into(),
            ext: (*ext).into(),
            size: *size,
        })
        .collect();
    let items: Vec<serde_json::Value> = infos
        .iter()
        .enumerate()
        .map(|(index, info)| {
            json!({
                "id": index + 1, "asset": info.id,
                "x": index as f64 * 100.0, "y": 0, "w": 320, "h": 180, "angle": 0
            })
        })
        .collect();
    let header = serde_json::to_vec(&json!({
        "scene": {"items": items, "camera": [0.0, 0.0, 1.0], "preview": ""},
        "assets": infos,
    }))?;
    let mut file = BufWriter::with_capacity(1 << 20, fs::File::create(path)?);
    file.write_all(b"RBOARD01")?;
    file.write_all(&(header.len() as u64).to_le_bytes())?;
    file.write_all(&header)?;
    for (index, size) in assets.iter().map(|asset| asset.2).enumerate() {
        let mut done = 0u64;
        while done < size {
            let n = (size - done).min(1 << 20) as usize;
            file.write_all(&pattern(seeds[index], done, n))?;
            done += n as u64;
        }
    }
    file.flush()?;
    Ok(())
}

/// Two image frames plus extensions; returns the bytes and the offset just
/// past the first frame's block terminator.
fn sample_gif() -> (Vec<u8>, usize) {
    let mut gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
    gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
    gif.extend_from_slice(&[0x21, 0xf9, 0x04, 0, 0, 0, 0, 0]);
    let frame = [0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x4c, 0x01, 0];
    gif.extend_from_slice(&frame);
    let first_end = gif.len();
    gif.extend_from_slice(&frame);
    gif.push(0x3b);
    (gif, first_end)
}

#[test]
fn pur_notes_only_preserve_text_and_resolve_nested_positions() -> Result<()> {
    fn matrix(values: [f64; 9]) -> String {
        [0, 0, 0, 80, 0]
            .into_iter()
            .chain(values.into_iter().flat_map(f64::to_be_bytes))
            .map(char::from)
            .collect()
    }
    let dir = tempfile::tempdir()?;
    let database = dir.path().join("notes.db");
    let path = dir.path().join("notes.pur");
    {
        let db = rusqlite::Connection::open(&database)?;
        db.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY,parent INTEGER, transform BLOB,
                z REAL, name TEXT, opacity REAL, locked INTEGER);
             CREATE TABLE items_notes(id INTEGER PRIMARY KEY,text TEXT);
             INSERT INTO items_notes VALUES (0,'说明 & <原文>'),(5,'第二行'),(8,NULL);",
        )?;
        let root = matrix([0., 2., 0., -2., 0., 0., 100., 200., 1.]);
        let local = matrix([1., 0., 0., 0., 1., 0., 7., 9., 1.]);
        db.execute(
            "INSERT INTO items VALUES(0,-1,?1,0,NULL,1,0),
                 (5,0,?2,1,NULL,0.75,1),(8,5,?2,2,'标题',1,0)",
            [&root, &local],
        )?;
    }
    let mut bytes = fs::read(database)?;
    let size = bytes.len() as u64;
    bytes.extend_from_within(..4096);
    bytes[..4096].fill(0);
    bytes[..10].copy_from_slice(b"\x00\x00\x00\x06\x002\x00.\x001");
    bytes[14..22].copy_from_slice(&size.to_be_bytes());
    fs::write(&path, &bytes)?;
    let loaded = scene::load(&path)?;
    assert!(loaded.assets.is_empty());
    assert_eq!(loaded.skipped, 0);
    let items = &loaded.scene.items;
    assert_eq!(items.len(), 3);
    for item in items {
        assert_eq!(item.asset, 0);
        assert_eq!(item.props["type"], "note");
        assert_eq!(item.props["frame"], true);
        assert_eq!(item.props["memberIds"], json!([]));
        assert_eq!(item.angle, std::f64::consts::FRAC_PI_2);
        assert_eq!(item.props["titleH"], 88.);
    }
    assert_eq!(items[0].props["text"], "说明 & <原文>");
    assert_eq!(items[1].props["locked"], true);
    assert_eq!(items[1].props["opacity"], 0.75);
    assert_eq!((items[1].id, items[1].x, items[1].y), (6, 82., 214.));
    assert_eq!(items[2].props["text"], "标题");
    assert_eq!((items[2].x, items[2].y), (64., 228.));
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[test]
fn pur_parallel_reads_preserve_embedded_bytes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("sample.pur");
    let database = dir.path().join("original.db");
    let original: Vec<u8> = (0..325_013u32)
        .map(|n| (n.wrapping_mul(37) ^ (n >> 9)) as u8)
        .collect();
    {
        let db = rusqlite::Connection::open(&database)?;
        db.execute_batch(
            "CREATE TABLE images(id INTEGER PRIMARY KEY,data BLOB);
                          CREATE TABLE pad(v BLOB); INSERT INTO pad VALUES(zeroblob(8091));",
        )?;
        db.execute("INSERT INTO images VALUES(1,?)", [&original])?;
    }
    // Split in the middle of a SQLite page and a blob overflow chain.
    let mut bytes = fs::read(&database)?;
    let size = bytes.len();
    let prefix = bytes[..17631].to_vec();
    bytes[..prefix.len()].fill(0);
    bytes.extend_from_slice(&prefix);
    fs::write(&path, &bytes)?;
    let db = Arc::new(pur::PurFile::new(
        fs::File::open(&path)?,
        prefix,
        size as u64,
    ));
    let media = Media {
        info: Info {
            id: 1,
            name: "sample.png".into(),
            ext: "png".into(),
            size: original.len() as u64,
        },
        source: Source::Database(db.clone(), 1, None),
    };
    assert!(db.connect()?.execute("DELETE FROM images", []).is_err());
    thread::scope(|scope| {
        for k in 0..8 {
            let media = &media;
            let original = &original;
            scope.spawn(move || {
                for offset in [k * 317, k * 20003, original.len() - 16384] {
                    let mut buf = Vec::new();
                    media.copy(offset as u64, 16384, &mut buf).unwrap();
                    assert_eq!(buf, original[offset..offset + 16384]);
                }
            });
        }
    });
    let out = dir.path().join("extracted.png");
    media.extract(&out)?;
    assert_eq!(fs::read(&out)?, original);
    assert_eq!(fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn arbitrary_files_and_cards_survive_without_originals() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("附件.rboard");
    let store = Store::default();
    let files: [(&str, &[u8]); 6] = [
        ("说明.DOCX", b"\0document\xff"),
        ("图纸.3D", b"model"),
        ("archive.tar.gz", b"compressed"),
        ("README", b"no extension"),
        ("empty.png", b""),
        ("示例.html", b"<p>plain file</p>"),
    ];
    let mut items = vec![];
    for (index, (name, bytes)) in files.iter().enumerate() {
        let id = index as u64 + 1;
        let path = dir.path().join(name);
        fs::write(&path, bytes)?;
        let source = Media::from_path(path, id)?;
        assert_eq!(source.ui_info()["attachment"], true);
        store.lock().unwrap().insert(id, source);
        items.push(json!({"id":id,"asset":id,"x":0,"y":0,"w":320,"h":192,"name":name}));
    }
    items.push(json!({"id":7,"asset":0,"type":"link","url":"https://example.org/test?a=1&b=2","x":0,"y":0,"w":320,"h":192}));
    items.push(
        json!({"id":8,"asset":0,"type":"text","text":"第一行\n说明","x":0,"y":0,"w":320,"h":192}),
    );
    let mut scene: Scene = serde_json::from_value(json!({"items":items,"camera":[0,0,1]}))?;
    scene::layout(&mut scene.items, &Default::default(), "pack");
    scene::save(&board, scene, &store)?;
    for (name, _) in files {
        fs::remove_file(dir.path().join(name))?;
    }
    let loaded = scene::load(&board)?;
    assert_eq!(loaded.scene.items[6].props["url"], items[6]["url"]);
    assert_eq!(loaded.scene.items[7].props["text"], items[7]["text"]);
    assert_eq!(loaded.assets.len(), files.len());
    for (asset, (name, bytes)) in loaded.assets.iter().zip(files) {
        assert_eq!(asset.info.name, name);
        assert_eq!(asset.ui_info()["attachment"], true);
        let out = dir.path().join(name);
        asset.extract(&out)?;
        assert_eq!(fs::read(out)?, bytes);
    }
    // Attachments are stored as opaque bytes, never served as browser pages.
    let request = Request::builder().uri("/media/6").body(vec![])?;
    assert!(serve(request, &store).is_err());
    Ok(())
}
#[test]
fn extract_media_preserves_bytes_after_board_transforms() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("媒体.rboard");
    let store = Store::default();
    let mut items = vec![];
    for (id, name) in [(1, "封面.png"), (2, "动画.gif"), (3, "视频.mp4")] {
        let source = dir.path().join(name);
        let data = vec![id as u8; 20_000 + id];
        fs::write(&source, &data)?;
        let media = Media::from_path(source, id as u64)?;
        assert_eq!(media.ui_info()["attachment"], false);
        let out = dir.path().join(format!("direct-{name}"));
        media.extract(&out)?;
        assert_eq!(fs::read(out)?, data);
        store.lock().unwrap().insert(media.info.id, media);
        items.push(json!({"id":id,"asset":id,"x":0,"y":0,"w":45,"h":32,
            "angle":0.65,"crop":[0.1,0.2,0.2,0.1],"flipX":true,"time":1.5}));
    }
    let scene = serde_json::from_value(json!({"items":items,"camera":[0,0,1]}))?;
    scene::save(&board, scene, &store)?;
    for media in scene::load(&board)?.assets {
        let out = dir.path().join(format!("reopened-{}", media.info.name));
        media.extract(&out)?;
        let id = media.info.id as usize;
        assert_eq!(fs::read(out)?, vec![id as u8; 20_000 + id]);
    }
    Ok(())
}

#[test]
fn web_cards_accept_only_web_addresses() {
    assert!(web_url("https://example.org/资料?a=1&b=2#part").is_ok());
    assert!(web_url("http://localhost:8080/").is_ok());
    for value in [
        "invalid",
        "file:///C:/document",
        "data:text/plain,test",
        "javascript:void(0)",
        "https://user@example.org",
    ] {
        assert!(web_url(value).is_err(), "{value}");
    }
}
#[test]
fn conversion_prefers_libx264_then_falls_back_to_media_foundation() {
    let both = "Encoders:\n V..... libx264              libx264 H.264\n V..... h264_mf              H264 via MediaFoundation\n A..... aac                  AAC\n";
    assert_eq!(pick_video_encoder(both), Some(VideoEncoder::LibX264));
    let mf_only = "Encoders:\n V..... h264_mf              H264 via MediaFoundation\n V..... mpeg4                MPEG-4 part 2\n A..... aac                  AAC\n";
    assert_eq!(
        pick_video_encoder(mf_only),
        Some(VideoEncoder::MediaFoundation)
    );
    let none =
        "Encoders:\n V..... mpeg4                MPEG-4 part 2\n A..... aac                  AAC\n";
    assert_eq!(pick_video_encoder(none), None);
    assert!(!encoder_listed(none, "libx264"));
}
#[test]
fn conversion_formats_follow_available_encoders() {
    let fdm = ConvertCapabilities {
        encoders: "Encoders:\n V..... h264_mf  H264 via MediaFoundation\n V..... gif  GIF\n V..... mjpeg  MJPEG\n V..... bmp  BMP\n V..... png  PNG\n A..... aac  AAC\n".into(),
        filters: "Filters:\n ... palettegen  V->V\n ... paletteuse  VV->V\n ... fps  V->V\n ... scale  V->V\n".into(),
    };
    let video = convert_formats(ConvertKind::Video, &fdm);
    let ids: Vec<_> = video.iter().map(|f| f.id).collect();
    assert_eq!(ids, ["mp4", "mov", "mkv", "gif"]);
    assert!(video[0].recommended);
    let image = convert_formats(ConvertKind::Image, &fdm);
    let ids: Vec<_> = image.iter().map(|f| f.id).collect();
    assert_eq!(ids, ["png", "jpg", "bmp"]);
    assert!(image[0].recommended);

    let full = ConvertCapabilities {
        encoders: "Encoders:\n V..... libx264  x264\n V..... libvpx-vp9  VP9\n A..... libopus  Opus\n V..... libwebp  WebP\n".into(),
        filters: fdm.filters.clone(),
    };
    let video: Vec<_> = convert_formats(ConvertKind::Video, &full)
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert!(video.contains(&"webm"));
    let image: Vec<_> = convert_formats(ConvertKind::Image, &full)
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(image, ["webp"]);

    let bare = ConvertCapabilities {
        encoders: "Encoders:\n V..... mpeg4  MPEG-4\n".into(),
        filters: String::new(),
    };
    assert!(convert_formats(ConvertKind::Video, &bare).is_empty());
    assert!(convert_formats(ConvertKind::Image, &bare).is_empty());
}
#[test]
#[ignore = "Requires FFmpeg and a local clip"]
fn convert_and_stream() -> Result<()> {
    let path = env::var_os("REFBOARD_TEST_MOVIE").ok_or("missing video")?;
    let mp4 = convert(Media::from_path(PathBuf::from(path), 1)?, 2, "mp4")?;
    let mut head = Vec::new();
    mp4.copy(0, 16, &mut head)?;
    assert_eq!(&head[4..8], b"ftyp");
    let store = Store::default();
    let size = mp4.info.size;
    store.lock().unwrap().insert(2, mp4);
    let req = Request::builder()
        .uri("/media/2")
        .header("Range", "bytes=-2048")
        .body(vec![])?;
    let res = serve(req, &store)?;
    assert_eq!(res.status(), 206);
    assert_eq!(res.body().len(), 2048);
    assert_eq!(
        res.headers()["content-range"],
        format!("bytes {}-{}/{size}", size - 2048, size - 1)
    );
    Ok(())
}
#[test]
#[ignore = "Requires FFprobe and a local clip"]
fn embedded_frame_index() -> Result<()> {
    let path = env::var_os("REFBOARD_TEST_MOVIE").ok_or("missing video")?;
    let clip = Media::from_path(PathBuf::from(path), 1)?;
    let store = Store::default();
    store.lock().unwrap().insert(1, clip);
    let index = || -> Result<Vec<f64>> {
        let req = Request::builder().uri("/media/1?frames").body(vec![])?;
        let res = serve(req, &store)?;
        Ok(serde_json::from_slice(res.body())?)
    };
    let original = index()?;
    assert!(original.len() > 1 && original.windows(2).all(|t| t[0] < t[1]));
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("逐帧.rboard");
    let scene: Scene = serde_json::from_value(json!({
        "items":[{"id":1,"asset":1,"x":0,"y":0,"w":640,"h":360,"angle":0}],
        "camera":[0,0,1]
    }))?;
    scene::save(&board, scene, &store)?;
    let asset = scene::load(&board)?.assets.remove(0);
    store.lock().unwrap().insert(1, asset);
    assert_eq!(original, index()?);
    Ok(())
}
#[test]
fn uniform_size_fits_the_target_box_without_distortion() -> Result<()> {
    let mut items: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":1,"asset":1,"x":0,"y":0,"w":200,"h":100},
        {"id":2,"asset":2,"x":300,"y":0,"w":60,"h":120},
        {"id":3,"asset":3,"x":600,"y":0,"w":100,"h":100},
        {"id":4,"asset":4,"x":900,"y":0,"w":400,"h":200}
    ]))?;
    scene::layout(&mut items, &Default::default(), "size");
    // The first item defines a 200x100 target box. Others are scaled uniformly
    // to fit inside it, keeping their original width/height ratios.
    for (item, original) in items
        .iter()
        .skip(1)
        .zip([(60., 120.), (100., 100.), (400., 200.)])
    {
        let ratio = item.w / item.h;
        let original_ratio = original.0 / original.1;
        assert!(
            (ratio - original_ratio).abs() < 1e-9,
            "ratio {ratio} vs {original_ratio}"
        );
        assert!(
            item.w <= 200. + 1e-9 && item.h <= 100. + 1e-9,
            "{}x{}",
            item.w,
            item.h
        );
        assert!(
            (item.w - 200.).abs() < 1e-9 || (item.h - 100.).abs() < 1e-9,
            "one side should fill the target box: {}x{}",
            item.w,
            item.h
        );
    }
    assert_eq!((items[1].w, items[1].h), (50., 100.));
    assert_eq!((items[2].w, items[2].h), (100., 100.));
    assert_eq!((items[3].w, items[3].h), (200., 100.));
    Ok(())
}
#[test]
fn layout_ignores_frames_even_when_first_or_selected() -> Result<()> {
    let items: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":3,"asset":0,"type":"note","frame":true,"memberIds":[1,2],
         "x":-100,"y":0,"w":800,"h":600},
        {"id":1,"asset":1,"x":0,"y":0,"w":200,"h":100},
        {"id":2,"asset":2,"x":240,"y":80,"w":60,"h":120}
    ]))?;
    for action in ["width", "height", "size", "area", "pack", "left", "stack"] {
        let mut expected = items[1..].to_vec();
        scene::layout(&mut expected, &Default::default(), action);
        for selected in [vec![], vec![3, 1, 2], vec![1, 2]] {
            let mut actual = items.clone();
            scene::layout(&mut actual, &selected.into_iter().collect(), action);
            assert_eq!(
                serde_json::to_value(&actual[0])?,
                serde_json::to_value(&items[0])?
            );
            assert_eq!(
                serde_json::to_value(&actual[1..])?,
                serde_json::to_value(&expected)?,
                "{action}"
            );
        }
    }
    Ok(())
}
#[test]
fn interleaved_frames_pack_as_separate_blocks() -> Result<()> {
    let scene: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":7,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[1,3],"x":0,"y":0,"w":1,"h":1},
        {"id":8,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[2,4],"x":0,"y":0,"w":1,"h":1},
        {"id":1,"asset":1,"name":"d","x":0,"y":0,"w":100,"h":100},
        {"id":2,"asset":2,"name":"a","x":200,"y":0,"w":100,"h":100},
        {"id":3,"asset":3,"name":"b","x":400,"y":0,"w":100,"h":100},
        {"id":4,"asset":4,"name":"c","x":600,"y":0,"w":100,"h":100}
    ]))?;
    for action in ["pack", "byName", "byOrder"] {
        let mut items = scene.clone();
        let mut ids = scene::layout(&mut items, &Default::default(), action);
        ids.sort_unstable();
        assert_eq!(ids, [1, 2, 3, 4, 7, 8]);
        let [a, b, c, d] = &items[2..] else {
            unreachable!()
        };
        assert_eq!(a.x, c.x);
        assert_eq!(b.x, d.x);
        let inside = (a.y - c.y).abs() - 100.;
        let outside = (a.x - b.x).abs() - 100.;
        assert!((inside - 0.5).abs() < 1e-8);
        assert!((inside - outside).abs() < 1e-8);
        assert!(((b.y - d.y).abs() - 100. - inside).abs() < 1e-8);
        assert_eq!(a.y.min(c.y), b.y.min(d.y));
        assert_eq!(c.y < a.y, action == "byName");
    }
    for selected in [1, 7] {
        let mut items = scene.clone();
        let mut ids = scene::layout(&mut items, &[selected].into(), "pack");
        ids.sort_unstable();
        assert_eq!(ids, [1, 3, 7]);
        assert_eq!((items[3].x, items[5].x), (200., 600.));
    }
    Ok(())
}
#[test]
fn nested_groups_keep_interleaved_members_adjacent_on_every_level() -> Result<()> {
    // A and B alternate in board order and name order. The middle group
    // contains A + B. The outer group also contains a loose media item.
    let media: Vec<scene::Item> = (1..=8)
        .map(|id| {
            serde_json::from_value(json!({
                "id":id,"asset":id,"name":id.to_string(),"x":id*200,"y":0,"w":100,"h":100
            }))
        })
        .collect::<std::result::Result<_, _>>()?;
    let mut framed = media.clone();
    for (id, members) in [
        (11, vec![1, 3, 5]),
        (12, vec![2, 4, 6]),
        (13, (1..=6).collect()),
        (14, (1..=7).collect()),
    ] {
        framed.push(serde_json::from_value(json!({
            "id":id,"asset":0,"type":"note","frame":true,"memberIds":members,
            "x":0,"y":0,"w":100,"h":100,"titleH":32
        }))?);
    }
    let mut manual = media.clone();
    for (i, item) in manual[..7].iter_mut().enumerate() {
        item.props.insert("group".into(), json!(14));
        if i < 6 {
            item.props
                .insert("innerGroups".into(), json!([11 + i % 2, 13]));
        }
    }
    let mut mixed = framed[..10].to_vec();
    for i in [8, 9, 6] {
        mixed[i].props.insert("group".into(), json!(14));
    }
    for action in ["pack", "byOrder", "byName"] {
        for original in [&framed, &manual, &mixed] {
            let mut board = original.clone();
            let moved = scene::layout(&mut board, &[1].into(), action);
            assert_eq!(moved.len(), original.len() - 1);
            assert_eq!(
                moved.iter().collect::<std::collections::HashSet<_>>().len(),
                moved.len()
            );
            assert_eq!(board[7].x, media[7].x);
            let bounds = |indices: &[usize]| {
                let (mut l, mut t, mut r, mut b) = (
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                );
                for &i in indices {
                    l = l.min(board[i].x - 50.);
                    t = t.min(board[i].y - 50.);
                    r = r.max(board[i].x + 50.);
                    b = b.max(board[i].y + 50.);
                }
                [l, t, r, b]
            };
            let gap = |a: [f64; 4], b: [f64; 4]| {
                (a[0] - b[2])
                    .max(b[0] - a[2])
                    .max(a[1] - b[3])
                    .max(b[1] - a[3])
            };
            let a = bounds(&[0, 2, 4]);
            let b = bounds(&[1, 3, 5]);
            assert_eq!(gap(a, b), 0.5, "{action}");
            if original.len() != mixed.len() {
                assert_eq!(
                    gap(bounds(&[0, 1, 2, 3, 4, 5]), bounds(&[6])),
                    0.5,
                    "{action}"
                );
            }
            for ids in [[0, 2, 4], [1, 3, 5]] {
                for &i in &ids {
                    assert!(
                        ids.iter()
                            .any(|&j| j != i && gap(bounds(&[i]), bounds(&[j])) == 0.5)
                    );
                }
            }
        }
    }
    Ok(())
}
#[test]
fn pack_fills_free_space_beside_tall_media_inside_and_outside_frames() -> Result<()> {
    let scene: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":4,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[1,2,3],"x":0,"y":0,"w":1,"h":1},
        {"id":1,"asset":1,"x":0,"y":0,"w":100,"h":250},
        {"id":2,"asset":2,"x":200,"y":0,"w":100,"h":100},
        {"id":3,"asset":3,"x":400,"y":0,"w":100,"h":100}
    ]))?;
    for offset in [0, 1] {
        let mut items = scene[offset..].to_vec();
        scene::layout(&mut items, &Default::default(), "pack");
        let [tall, upper, lower] = &items[1 - offset..] else {
            unreachable!()
        };
        assert_eq!(upper.x, lower.x);
        assert_eq!(upper.x - tall.x, 100.5);
        assert_eq!(lower.y - upper.y, 100.5);
        assert!(lower.y + 50. < tall.y + 125.);
    }
    Ok(())
}
#[test]
fn three_portraits_pack_in_one_tight_row() -> Result<()> {
    let mut items: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":4,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[1,2,3],"x":0,"y":0,"w":1,"h":1},
        {"id":1,"asset":1,"x":0,"y":0,"w":90,"h":140},
        {"id":2,"asset":2,"x":200,"y":0,"w":105,"h":140},
        {"id":3,"asset":3,"x":400,"y":0,"w":77,"h":108}
    ]))?;
    scene::layout(&mut items, &Default::default(), "pack");
    for pair in items[1..].windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert_eq!(a.y - a.h / 2., b.y - b.h / 2.);
        assert!((b.x - a.x - (a.w + b.w) / 2. - 0.45).abs() < 1e-8);
    }
    Ok(())
}
#[test]
fn small_frames_pack_without_a_minimum_width_or_extra_padding() -> Result<()> {
    let mut items: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":3,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[1],"x":0,"y":0,"w":128,"h":94},
        {"id":4,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[2],"x":100,"y":0,"w":128,"h":94},
        {"id":1,"asset":1,"x":0,"y":0,"w":44,"h":30},
        {"id":2,"asset":2,"x":100,"y":0,"w":44,"h":30}
    ]))?;
    // The same two 44 x 30 images must occupy exactly the same positions with
    // or without frames, even when the two labels have different heights.
    items[0].props.insert("titleH".into(), json!(4));
    for action in ["pack", "byName", "byOrder"] {
        let mut bare = items[2..].to_vec();
        let mut framed = items.clone();
        scene::layout(&mut bare, &Default::default(), action);
        scene::layout(&mut framed, &Default::default(), action);
        assert_eq!(
            serde_json::to_value(&framed[2..])?,
            serde_json::to_value(&bare)?
        );
        if action != "pack" {
            assert!((framed[3].y - framed[2].y - 30.15).abs() < 1e-8);
        }
    }
    Ok(())
}
#[test]
fn fixed_frame_label_does_not_displace_selected_media() -> Result<()> {
    let mut items: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":3,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[1],"x":0,"y":100,"w":100,"h":100},
        {"id":1,"asset":1,"x":0,"y":100,"w":100,"h":100},
        {"id":2,"asset":2,"x":0,"y":0,"w":100,"h":99}
    ]))?;
    scene::layout(&mut items, &[2].into(), "pack");
    assert_eq!((items[2].x, items[2].y), (0., 0.));
    Ok(())
}
#[test]
fn shared_members_are_arranged_once_and_locks_anchor_the_group() -> Result<()> {
    let mut items: Vec<scene::Item> = serde_json::from_value(json!([
        {"id":10,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[1,2],"x":0,"y":0,"w":1,"h":1},
        {"id":11,"asset":0,"type":"note","frame":true,"titleH":32,"memberIds":[2,3],"x":0,"y":0,"w":1,"h":1},
        {"id":1,"asset":1,"x":0,"y":0,"w":100,"h":100},
        {"id":2,"asset":2,"x":200,"y":0,"w":100,"h":100},
        {"id":3,"asset":3,"x":400,"y":0,"w":100,"h":100,"group":42},
        {"id":4,"asset":4,"x":600,"y":0,"w":100,"h":100,"group":42}
    ]))?;
    let mut ids = scene::layout(&mut items, &[10].into(), "pack");
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3, 4, 10, 11]);
    items[3].props.insert("locked".into(), json!(true));
    let before = serde_json::to_value(&items)?;
    assert!(scene::layout(&mut items, &Default::default(), "byOrder").is_empty());
    assert_eq!(before, serde_json::to_value(items)?);
    Ok(())
}
#[test]
fn note_frame_preserves_layer_and_geometry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("注释框.rboard");
    let scene: Scene = serde_json::from_value(json!({
        "items": [
            {"id":3,"asset":0,"type":"note","frame":true,"text":"注释 1","memberIds":[1],
             "x":20,"y":-16,"w":340,"h":220,"angle":0,"baseW":340,"baseH":220,"titleH":32},
            {"id":1,"asset":0,"type":"note","text":"原有文字","x":20,"y":0,
             "w":120,"h":40,"baseW":120,"angle":0}
        ],
        "camera":[0,0,1]
    }))?;
    let expected = serde_json::to_value(&scene.items)?;
    scene::save(&path, scene, &Store::default())?;
    let loaded = scene::load(&path)?;
    assert!(loaded.assets.is_empty());
    assert_eq!(serde_json::to_value(loaded.scene.items)?, expected);
    Ok(())
}
#[test]
fn save_reopen_seek_and_overwrite() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("中文测试.rboard");
    let store = Store::default();
    let media = env::var_os("REFBOARD_TEST_MOVIE").map(PathBuf::from);
    let movie = match media {
        Some(path) => Media::from_path(path, 1)?,
        None => Media {
            info: Info {
                id: 1,
                name: "clip.mp4".into(),
                ext: "mp4".into(),
                size: 10,
            },
            source: Source::Bytes(Arc::new(b"0123456789".to_vec())),
        },
    };
    let mut original = vec![];
    movie.copy(0, movie.info.size, &mut original)?;
    store.lock().unwrap().insert(1, movie);
    let scene: Scene = serde_json::from_value(
        json!({"items":[{"id":1,"asset":1,"x":-12,"y":22,"w":960,"h":540,"angle":0.3,"time":4.25,"loop":true},
        {"id":2,"asset":1,"x":210,"y":10,"w":240,"h":135,"angle":0.0}],"camera":[5.0,6.0,0.45]}),
    )?;
    scene::save(&path, scene, &store)?;
    for _ in 0..2 {
        let loaded = scene::load(&path)?;
        assert_eq!(loaded.assets.len(), 1);
        assert_eq!(loaded.scene.items.len(), 2);
        assert_eq!(loaded.scene.items[0].props["time"], 4.25);
        assert_eq!(loaded.scene.camera, [5.0, 6.0, 0.45]);
        store
            .lock()
            .unwrap()
            .insert(1, loaded.assets.into_iter().next().unwrap());
        let start = original.len() / 2;
        let req = Request::builder()
            .uri("/media/1")
            .header("Range", format!("bytes={start}-"))
            .body(vec![])?;
        let res = serve(req, &store)?;
        assert_eq!(res.status(), 206);
        assert_eq!(
            res.body(),
            &original[start..(start + 4194304).min(original.len())]
        );
        scene::save(&path, loaded.scene, &store)?;
    }
    let mut data = vec![];
    let asset = scene::load(&path)?.assets.remove(0);
    asset.copy(0, asset.info.size, &mut data)?;
    assert_eq!(original.len(), data.len());
    assert!(original == data);
    Ok(())
}
#[test]
#[ignore = "Requires a local PureRef 2.1 scene with embedded media"]
fn pur_import() -> Result<()> {
    let path = env::var_os("REFBOARD_TEST_PUR").ok_or("missing test scene")?;
    let loaded = scene::load(Path::new(&path))?;
    let count = loaded.scene.items.len();
    let assets = Store::default();
    for m in loaded.assets {
        let id = m.info.id;
        let gif = m.info.ext == "gif";
        assets.lock().unwrap().insert(id, m);
        let req = Request::builder()
            .uri(format!("/media/{id}?poster"))
            .body(vec![])?;
        let data = serve(req, &assets)?.into_body();
        if gif {
            assert!(data.starts_with(b"GIF"));
            assert_eq!(data.last(), Some(&0x3b));
        }
        assert!(!data.is_empty());
    }
    println!(
        "Decoded {count} items, skipped {}. Verified {} media responses.",
        loaded.skipped,
        assets.lock().unwrap().len()
    );
    assert!(count > 0);
    Ok(())
}

#[test]
fn shared_board_reads_are_concurrent_and_exact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("并发.rboard");
    let sizes = [1_500_000u64, 2_300_000, 777_777];
    let seeds = [3u8, 17, 91];
    write_pattern_board(
        &board,
        &[
            ("a.png", "png", sizes[0]),
            ("b.mp4", "mp4", sizes[1]),
            ("c.gif", "gif", sizes[2]),
        ],
        &seeds,
    )?;
    let loaded = scene::load(&board)?;
    assert_eq!(loaded.copied, 0);
    assert!(
        loaded
            .assets
            .iter()
            .all(|asset| matches!(asset.source, Source::Shared(..)))
    );
    thread::scope(|scope| {
        for worker in 0..12u64 {
            let assets = &loaded.assets;
            scope.spawn(move || {
                let mut state = worker.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
                for round in 0..40u64 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let index = (state % assets.len() as u64) as usize;
                    let asset = &assets[index];
                    let size = asset.info.size;
                    let (offset, len) = match round % 5 {
                        0 => (0, size),
                        1 => (size - 1, 1),
                        2 => {
                            let offset = state % size;
                            (offset, (size - offset).min(1 + (state >> 20) % 80_000))
                        }
                        3 => {
                            let offset = (state % (size / 2)).max(1);
                            (offset, (size - offset).min(300_000))
                        }
                        _ => {
                            let offset = state % size;
                            (offset, (1 + (state >> 24) % 4096).min(size - offset))
                        }
                    };
                    let mut data = Vec::new();
                    asset.copy(offset, len, &mut data).unwrap();
                    assert_eq!(
                        data,
                        pattern(seeds[index], offset, len as usize),
                        "worker {worker} round {round} asset {index} at {offset}+{len}"
                    );
                }
                // Every worker also streams a whole asset from offset zero. A
                // shared cursor (as opposed to positional reads) would corrupt
                // at least some of these transfers.
                let mut whole = Vec::new();
                assets[0].copy(0, assets[0].info.size, &mut whole).unwrap();
                assert_eq!(whole, pattern(seeds[0], 0, sizes[0] as usize));
            });
        }
    });
    assert!(
        loaded.assets[0]
            .copy(sizes[0] - 1, 2, &mut Vec::new())
            .is_err()
    );
    assert!(loaded.assets[0].copy(sizes[0], 0, &mut Vec::new()).is_ok());
    Ok(())
}

#[test]
fn legacy_board_handle_reads_positionally_despite_a_shared_cursor() -> Result<()> {
    use std::io::{Seek, SeekFrom};
    use std::sync::Mutex;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("converted.mp4");
    let data = pattern(5, 0, 3 * 1024 * 1024 + 333);
    fs::write(&path, &data)?;
    let media = Media {
        info: Info {
            id: 1,
            name: "converted.mp4".into(),
            ext: "mp4".into(),
            size: data.len() as u64,
        },
        source: Source::Board(Arc::new(Mutex::new(fs::File::open(&path)?)), 0),
    };
    // Move the shared cursor away from zero. Reads must use the explicit
    // offset passed to seek_read and ignore this position.
    if let Source::Board(file, _) = &media.source {
        file.lock().unwrap().seek(SeekFrom::Start(123_456))?;
    }
    thread::scope(|scope| {
        for worker in 0..8u64 {
            let media = &media;
            let data = &data;
            scope.spawn(move || {
                let mut state = worker.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
                for _ in 0..24 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let offset = state % (data.len() as u64 - 1);
                    let len = (1 + (state >> 20) % 300_000).min(data.len() as u64 - offset);
                    let mut out = Vec::new();
                    media.copy(offset, len, &mut out).unwrap();
                    assert_eq!(out, &data[offset as usize..(offset + len) as usize]);
                }
                let mut whole = Vec::new();
                media.copy(0, data.len() as u64, &mut whole).unwrap();
                assert_eq!(whole, *data);
            });
        }
    });
    Ok(())
}

#[test]
fn large_board_loads_without_copy_and_can_be_replaced_while_loaded() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("大场景.rboard");
    let sizes = [17 * 1024 * 1024 + 7u64, 15 * 1024 * 1024 + 13];
    let seeds = [23u8, 197];
    let payload: u64 = sizes.iter().sum();
    write_pattern_board(
        &board,
        &[
            ("large-a.mp4", "mp4", sizes[0]),
            ("large-b.png", "png", sizes[1]),
        ],
        &seeds,
    )?;
    assert!(fs::metadata(&board)?.len() > 32 * 1024 * 1024);
    // Quantify the copy that opening now avoids: a writer that denies delete
    // sharing forces the compatibility snapshot path for the same archive.
    let writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&board)?;
    let fallback = std::time::Instant::now();
    let snapshot = scene::load(&board)?;
    let fallback_elapsed = fallback.elapsed();
    assert_eq!(snapshot.copied, payload);
    eprintln!(
        "large board ({} MiB payload): fallback snapshot copy took {fallback_elapsed:?}",
        payload >> 20
    );
    drop(writer);
    drop(snapshot);
    let started = std::time::Instant::now();
    let loaded = scene::load(&board)?;
    let shared_elapsed = started.elapsed();
    eprintln!(
        "large board ({} MiB payload): shared open took {:?}",
        payload >> 20,
        shared_elapsed
    );
    assert_eq!(loaded.copied, 0);
    assert!(
        loaded
            .assets
            .iter()
            .all(|asset| matches!(asset.source, Source::Shared(..)))
    );
    let verify = |assets: &[Media]| -> Result<()> {
        for (index, asset) in assets.iter().enumerate() {
            let seed = seeds[index];
            let size = sizes[index];
            let mut at = 0u64;
            while at < size {
                let n = (size - at).min(1 << 20) as usize;
                let mut chunk = Vec::new();
                asset.copy(at, n as u64, &mut chunk)?;
                assert_eq!(chunk, pattern(seed, at, n), "asset {index} at {at}");
                at += n as u64;
            }
        }
        Ok(())
    };
    verify(&loaded.assets)?;
    // Keep the original archive open through clones in a store, just as the
    // running application does while saving the currently loaded scene.
    let store = Store::default();
    for asset in &loaded.assets {
        store.lock().unwrap().insert(asset.info.id, asset.clone());
    }
    // A second generation opened before the replacement must stay valid too.
    let older = scene::load(&board)?;
    assert_eq!(older.copied, 0);
    let next_scene: Scene = serde_json::from_value(json!({
        "items": [
            {"id": 1, "asset": 1, "x": 0, "y": 0, "w": 640, "h": 360, "angle": 0.25},
            {"id": 2, "asset": 2, "x": 700, "y": 0, "w": 640, "h": 360}
        ],
        "camera": [12.0, -34.0, 0.75]
    }))?;
    let saved = std::time::Instant::now();
    scene::save(&board, next_scene, &store)?;
    eprintln!(
        "replacement save over {} MiB archive while loaded took {:?}",
        payload >> 20,
        saved.elapsed()
    );
    // Old handles still serve the original bytes; the path holds the new archive.
    verify(&loaded.assets)?;
    verify(&older.assets)?;
    let fresh = scene::load(&board)?;
    assert_eq!(fresh.copied, 0);
    assert_eq!(fresh.scene.camera, [12.0, -34.0, 0.75]);
    verify(&fresh.assets)?;
    // The old snapshot also survives deletion of the path (FILE_SHARE_DELETE).
    fs::remove_file(&board)?;
    verify(&loaded.assets)?;
    assert!(scene::load(&board).is_err());
    Ok(())
}

#[test]
fn board_falls_back_to_a_private_snapshot_when_shared_open_is_refused() -> Result<()> {
    use std::io::{Read as _, Seek, SeekFrom, Write as _};
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("被占用.rboard");
    let sizes = [1_250_000u64, 333_333];
    let seeds = [42u8, 7];
    write_pattern_board(
        &board,
        &[("a.png", "png", sizes[0]), ("b.gif", "gif", sizes[1])],
        &seeds,
    )?;
    // A concurrent writer that allows reads but not delete sharing makes the
    // shared open fail with a sharing violation, exercising the old fallback.
    let mut writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&board)?;
    let loaded = scene::load(&board)?;
    assert_eq!(loaded.copied, sizes.iter().sum::<u64>());
    assert!(
        loaded
            .assets
            .iter()
            .all(|asset| matches!(asset.source, Source::Shared(..)))
    );
    let mut prefix = [0u8; 16];
    fs::File::open(&board)?.read_exact(&mut prefix)?;
    let data_start = 16 + u64::from_le_bytes(prefix[8..16].try_into()?);
    writer.seek(SeekFrom::Start(data_start + 100_000))?;
    writer.write_all(&[0u8; 64])?;
    writer.flush()?;
    // The snapshot must not see the in-place edit made after it was copied.
    let mut before = Vec::new();
    loaded.assets[0].copy(90_000, 80_000, &mut before)?;
    assert_eq!(before, pattern(seeds[0], 90_000, 80_000));
    drop(writer);
    // Without the writer, opening shares the archive again and does see the
    // modified bytes on disk.
    let again = scene::load(&board)?;
    assert_eq!(again.copied, 0);
    let mut after = Vec::new();
    again.assets[0].copy(90_000, 80_000, &mut after)?;
    let mut expected = pattern(seeds[0], 90_000, 80_000);
    expected[10_000..10_064].fill(0);
    assert_eq!(after, expected);
    Ok(())
}

#[test]
fn serve_keeps_range_head_and_gif_poster_semantics_for_shared_media() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let board = dir.path().join("协议.rboard");
    let store = Store::default();
    let video = pattern(77, 0, 4_500_000);
    let image = pattern(3, 0, 40);
    let (gif, first_end) = sample_gif();
    let bad = b"not a gif window".to_vec();
    let inputs: [(&str, &str, Vec<u8>); 4] = [
        ("video.mp4", "mp4", video.clone()),
        ("pic.png", "png", image.clone()),
        ("anim.gif", "gif", gif.clone()),
        ("bad.gif", "gif", bad.clone()),
    ];
    let mut items = vec![];
    for (index, (name, ext, bytes)) in inputs.into_iter().enumerate() {
        let id = index as u64 + 1;
        let media = Media {
            info: Info {
                id,
                name: name.into(),
                ext: ext.into(),
                size: bytes.len() as u64,
            },
            source: Source::Bytes(Arc::new(bytes)),
        };
        store.lock().unwrap().insert(id, media);
        items.push(json!({"id": id, "asset": id, "x": 0, "y": 0, "w": 320, "h": 180}));
    }
    let scene_data: Scene = serde_json::from_value(json!({"items": items, "camera": [0, 0, 1]}))?;
    scene::save(&board, scene_data, &store)?;
    // Replace the store with assets read through the shared archive handle.
    let loaded = scene::load(&board)?;
    assert_eq!(loaded.copied, 0);
    let shared = Store::default();
    for asset in &loaded.assets {
        shared.lock().unwrap().insert(asset.info.id, asset.clone());
    }
    let get = |uri: &str, range: Option<&str>| -> Result<wry::http::Response<Vec<u8>>> {
        let mut builder = Request::builder().uri(uri);
        if let Some(range) = range {
            builder = builder.header("Range", range);
        }
        Ok(serve(builder.body(vec![])?, &shared)?)
    };
    // Full body.
    let res = get("/media/1", None)?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "video/mp4");
    assert_eq!(res.headers()["accept-ranges"], "bytes");
    assert_eq!(res.headers()["cache-control"], "no-store");
    assert_eq!(res.headers()["content-length"], video.len().to_string());
    assert_eq!(res.body(), &video);
    // Closed, suffix and open-ended ranges.
    let res = get("/media/1", Some("bytes=10-29"))?;
    assert_eq!(res.status(), 206);
    assert_eq!(
        res.headers()["content-range"],
        format!("bytes 10-29/{}", video.len())
    );
    assert_eq!(res.headers()["content-length"], "20");
    assert_eq!(res.body(), &video[10..30]);
    let res = get("/media/1", Some("bytes=-64"))?;
    assert_eq!(res.status(), 206);
    assert_eq!(
        res.headers()["content-range"],
        format!(
            "bytes {}-{}/{}",
            video.len() - 64,
            video.len() - 1,
            video.len()
        )
    );
    assert_eq!(res.body(), &video[video.len() - 64..]);
    let initial = get("/media/1", Some("bytes=0-"))?;
    assert_eq!(initial.status(), 206);
    assert_eq!(
        initial.headers()["content-range"],
        format!("bytes 0-262143/{}", video.len())
    );
    assert_eq!(initial.body(), &video[..262144]);
    let res = get("/media/1", Some("bytes=100-"))?;
    let capped = 100 + 4 * 1024 * 1024 - 1;
    assert_eq!(res.status(), 206);
    assert_eq!(
        res.headers()["content-range"],
        format!("bytes 100-{capped}/{}", video.len())
    );
    assert_eq!(res.body().len(), 4 * 1024 * 1024);
    assert_eq!(res.body(), &video[100..100 + 4 * 1024 * 1024]);
    // Unsatisfiable range.
    let res = get("/media/2", Some("bytes=40-"))?;
    assert_eq!(res.status(), 416);
    assert_eq!(res.headers()["content-range"], "bytes */40");
    assert!(res.body().is_empty());
    // HEAD never carries a body but keeps the full length.
    let head = serve(
        Request::builder()
            .method("HEAD")
            .uri("/media/1")
            .body(vec![])?,
        &shared,
    )?;
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-length"], video.len().to_string());
    assert!(head.body().is_empty());
    // Small full read.
    let res = get("/media/2", None)?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.body(), &image);
    // Concurrent range requests through `serve` and the shared archive.
    thread::scope(|scope| {
        for worker in 0..8u64 {
            let shared = &shared;
            let video = &video;
            scope.spawn(move || {
                for round in 0..12u64 {
                    let start = (worker * 7919 + round * 104_729) % 3_000_000;
                    let end = (start + 37_000 + worker * 31).min(video.len() as u64 - 1);
                    let req = Request::builder()
                        .uri("/media/1")
                        .header("Range", format!("bytes={start}-{end}"))
                        .body(vec![])
                        .unwrap();
                    let res = serve(req, shared).unwrap();
                    assert_eq!(res.status(), 206);
                    assert_eq!(
                        res.headers()["content-range"],
                        format!("bytes {start}-{end}/{}", video.len())
                    );
                    assert_eq!(res.body(), &video[start as usize..=end as usize]);
                }
            });
        }
    });
    // GIF poster: only the first complete frame plus a trailer is returned.
    let res = get("/media/3?poster", None)?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "image/gif");
    assert_eq!(res.headers()["accept-ranges"], "bytes");
    assert_eq!(res.headers()["content-length"], (first_end + 1).to_string());
    assert_eq!(res.body().len(), first_end + 1);
    assert_eq!(&res.body()[..first_end], &gif[..first_end]);
    assert_eq!(res.body().last(), Some(&0x3b));
    // Poster ignores a Range header, exactly like the old implementation.
    let res = get("/media/3?poster", Some("bytes=0-1"))?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.body().len(), first_end + 1);
    // A stream without a complete first frame keeps the whole window.
    let res = get("/media/4?poster", None)?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.body(), &bad);
    // `poster` on a non-GIF is still treated as a normal full request.
    let res = get("/media/2?poster", None)?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.body(), &image);
    Ok(())
}

// ---------------------------------------------------------------------------
// GIF overview proxies (src/proxy.rs)
// ---------------------------------------------------------------------------

/// The proxy cache is process-global, so tests that redirect it run one at a
/// time. The trim test uses an explicit directory and does not need the lock.
static PROXY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn embedded_proxy_cache_survives_board_move_without_ffmpeg() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    let dir = tempfile::tempdir()?;
    let gif_dir = dir.path().join("GifProxyLadder-v1");
    let video_dir = dir.path().join("VideoProxy-v1");
    proxy::use_gif_ladder_cache_dir(&gif_dir);
    proxy::use_video_cache_dir(&video_dir);
    let store = Store::default();
    let mut items = vec![];
    let mut media = vec![];
    for (id, name, data) in [
        (1u64, "clip.mp4", b"video-source-bytes".as_slice()),
        (2, "clip.gif", b"gif-source-bytes".as_slice()),
    ] {
        let source_path = dir.path().join(name);
        fs::write(&source_path, data)?;
        let item = Media::from_path(source_path, id)?;
        store.lock().unwrap().insert(id, item.clone());
        media.push(item);
        items.push(json!({
            "id": id, "asset": id, "x": 0, "y": 0, "w": 320, "h": 180
        }));
    }
    let mut video_proxy = vec![0u8; 4096];
    video_proxy[..12].copy_from_slice(b"\x00\x00\x00\x20ftypisom");
    let mut gif_proxy = b"GIF89a".to_vec();
    gif_proxy.resize(4096, 0x2c);
    fs::create_dir_all(&video_dir)?;
    fs::create_dir_all(&gif_dir)?;
    let video_key = proxy::cache_key_hex(&media[0])?;
    let gif_key = proxy::cache_key_hex(&media[1])?;
    fs::write(video_dir.join(format!("{video_key}-640.mp4")), &video_proxy)?;
    assert_eq!(proxy::probe_video(&media[0], "overview")?, "640");
    let mut overview = video_proxy.clone();
    overview[300] = 17;
    fs::write(
        video_dir.join(format!("{video_key}-overview.mp4")),
        &overview,
    )?;
    fs::write(gif_dir.join(format!("{gif_key}-640.gif")), &gif_proxy)?;
    let board = dir.path().join("portable.rboard");
    let scene = serde_json::from_value(json!({"items": items, "camera": [0, 0, 1]}))?;
    scene::save(&board, scene, &store)?;
    let asset_bytes: u64 = media.iter().map(|m| m.info.size).sum();
    assert!(fs::metadata(&board)?.len() > asset_bytes + 128);
    fs::remove_dir_all(&video_dir)?;
    fs::remove_dir_all(&gif_dir)?;
    let loaded = scene::load(&board)?;
    assert_eq!(proxy::render_video(&loaded.assets[0], "640")?, video_proxy);
    assert_eq!(
        proxy::render_video(&loaded.assets[0], "overview")?,
        overview
    );
    let range = serve(
        Request::builder()
            .uri("/media/1?vproxy=overview")
            .header("Range", "bytes=299-301")
            .body(vec![])?,
        &store,
    )?;
    assert_eq!(range.status(), 206);
    assert_eq!(range.body(), &[0, 17, 0]);
    assert_eq!(range.headers()["content-range"], "bytes 299-301/4096");
    assert!(proxy::probe_video(&media[0], "../overview").is_err());
    assert_eq!(proxy::render(&loaded.assets[1], "640")?, gif_proxy);
    Ok(())
}

#[test]
fn overview_transcode_preserves_source_and_produces_15fps() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    if !proxy_ffmpeg_available() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    proxy::use_video_cache_dir(&tmp.path().join("cache"));
    let source = tmp.path().join("sample.mp4");
    let status = Command::new(media::ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=960x540:rate=60:duration=1",
            "-c:v",
            "mpeg4",
        ])
        .arg(&source)
        .status()?;
    assert!(status.success());
    let original = fs::read(&source)?;
    let item = Media {
        info: Media::from_path(source.clone(), 7)?.info,
        source: Source::Bytes(Arc::new(original.clone())),
    };
    let store = Store::default();
    store.lock().unwrap().insert(7, item);
    let get = |url| serve(Request::builder().uri(url).body(vec![]).unwrap(), &store);
    assert_eq!(get("/media/7?vcheck=overview")?.body(), b"missing");
    assert!(get("/media/7?vprepare=overview")?.body().is_empty());
    assert_eq!(get("/media/7?vcheck=overview")?.body(), b"ready");
    assert_eq!(get("/media/7?vcheck=640")?.body(), b"missing");
    let proxy = tmp.path().join("check.mp4");
    fs::write(&proxy, get("/media/7?vproxy=overview")?.body())?;
    let decoded = Command::new(media::ffmpeg())
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(proxy)
        .args(["-an", "-f", "framemd5", "pipe:1"])
        .output()?;
    assert!(decoded.status.success());
    let frames = String::from_utf8(decoded.stdout)?;
    assert!(frames.contains("640x360"));
    assert_eq!(frames.lines().filter(|l| l.starts_with("0,")).count(), 15);
    assert_eq!(get("/media/7")?.body(), &original);
    assert_eq!(fs::read(source)?, original);
    Ok(())
}

fn proxy_ffmpeg_available() -> bool {
    std::process::Command::new(crate::media::ffmpeg())
        .arg("-version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Encode a small real animated GIF for proxy tests using the local FFmpeg.
/// Returns None when FFmpeg cannot run, so the caller can skip the test.
fn proxy_input_gif(path: &Path, source: &str) -> Option<Vec<u8>> {
    proxy_input_gif_at_rate(path, source, 24)
}
fn proxy_input_gif_at_rate(path: &Path, source: &str, rate: u32) -> Option<Vec<u8>> {
    let status = std::process::Command::new(crate::media::ffmpeg())
        .args([
            "-y",
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            source,
            "-vf",
            &format!("fps={rate},split[s0][s1];[s0]palettegen=max_colors=64[p];[s1][p]paletteuse"),
            "-loop",
            "0",
        ])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

fn gif_dimensions(bytes: &[u8]) -> Option<(u16, u16)> {
    if bytes.len() < 10 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    Some((
        u16::from_le_bytes([bytes[6], bytes[7]]),
        u16::from_le_bytes([bytes[8], bytes[9]]),
    ))
}

/// Frame delays in centiseconds, parsed just far enough to check the rate of
/// a generated proxy.
fn gif_frame_delays(bytes: &[u8]) -> Vec<u16> {
    fn skip_blocks(bytes: &[u8], mut i: usize) -> usize {
        loop {
            let Some(&n) = bytes.get(i) else {
                return bytes.len();
            };
            i += 1 + n as usize;
            if n == 0 {
                return i;
            }
        }
    }
    let mut delays = Vec::new();
    if bytes.len() < 13 {
        return delays;
    }
    let packed = bytes[10];
    let mut i = 13
        + if packed & 0x80 != 0 {
            6 << (packed & 7)
        } else {
            0
        };
    let mut delay = 0u16;
    while i < bytes.len() {
        match bytes[i] {
            0x21 => {
                if bytes.get(i + 1) == Some(&0xf9) && bytes.get(i + 2) == Some(&4) {
                    delay = u16::from_le_bytes([bytes[i + 4], bytes[i + 5]]);
                }
                i = skip_blocks(bytes, i + 2);
            }
            0x2c => {
                if i + 10 > bytes.len() {
                    break;
                }
                let flags = bytes[i + 9];
                i +=
                    10 + if flags & 0x80 != 0 {
                        6 << (flags & 7)
                    } else {
                        0
                    } + 1;
                i = skip_blocks(bytes, i);
                delays.push(delay);
                delay = 0;
            }
            _ => break,
        }
    }
    delays
}

#[test]
fn gif_proxy_rejects_invalid_profiles_and_non_gif() {
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
    let media = Media {
        info: Info {
            id: 1,
            name: "x.gif".into(),
            ext: "gif".into(),
            size: gif.len() as u64,
        },
        source: Source::Bytes(Arc::new(gif)),
    };
    for bad in [
        "", "0", "72", "359", "360.0", "720", "abc", "-360", "+360", "360&x=1",
    ] {
        assert!(proxy::render(&media, bad).is_err(), "profile {bad:?}");
    }
    let png = Media {
        info: Info {
            id: 2,
            name: "x.png".into(),
            ext: "png".into(),
            size: 8,
        },
        source: Source::Bytes(Arc::new(vec![0u8; 8])),
    };
    assert!(proxy::render(&png, "360").is_err());
    let empty = Media {
        info: Info {
            id: 3,
            name: "empty.gif".into(),
            ext: "gif".into(),
            size: 0,
        },
        source: Source::Bytes(Arc::new(Vec::new())),
    };
    assert!(proxy::render(&empty, "360").is_err());
}

#[test]
fn gif_overview_limits_long_edge_and_preserves_loop_time() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    if !proxy_ffmpeg_available() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    proxy::use_gif_ladder_cache_dir(&dir.path().join("overview"));
    for (rate, size) in [(24, "960x540"), (30, "360x640"), (6, "320x320")] {
        let path = dir.path().join(format!("source-{rate}.gif"));
        let gif = proxy_input_gif_at_rate(
            &path,
            &format!("testsrc2=size={size}:rate={rate}:duration=2"),
            rate,
        )
        .ok_or("cannot encode test GIF")?;
        let item = Media::from_path(path.clone(), 1)?;
        let (key, source) = media::gif_info(&item)?;
        let bytes = proxy::render(&item, "240")?;
        let overview = media::gif_timeline(&bytes)?;
        assert_eq!(overview.width.max(overview.height), 240);
        assert_eq!(overview.loops, 0);
        assert_eq!(overview.duration, source.duration);
        assert!(overview.times.len() <= (source.duration * 15.0).ceil() as usize);
        if rate == 6 {
            assert_eq!(overview.times, source.times);
        } else {
            assert!(overview.times.len() < source.times.len());
        }
        assert!(proxy::cached_gif_tiers(&key).contains(&240));
        assert_eq!(proxy::render(&item, "240")?, bytes);
        assert_eq!(fs::read(path)?, gif);
        if rate == 24 {
            let regular = proxy::render(&item, "480")?;
            let old = media::gif_timeline(&regular)?;
            eprintln!(
                "regular {}x{} x{} frames ({} bytes), overview {}x{} x{} frames ({} bytes)",
                old.width,
                old.height,
                old.times.len(),
                regular.len(),
                overview.width,
                overview.height,
                overview.times.len(),
                bytes.len()
            );
        }
    }
    Ok(())
}

#[test]
fn gif_proxy_generates_from_every_source_and_reuses_content_key() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    if !proxy_ffmpeg_available() {
        eprintln!("skipping gif proxy source test: FFmpeg is unavailable");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("GifProxy-v1");
    proxy::use_cache_dir(&cache);
    proxy::reset_stats();
    let input_path = dir.path().join("source.gif");
    let Some(gif) = proxy_input_gif(&input_path, "testsrc2=size=640x360:rate=24:duration=0.4")
    else {
        eprintln!("skipping gif proxy source test: FFmpeg could not encode the sample");
        return Ok(());
    };
    let size = gif.len() as u64;

    // 1) File source: its path can go to FFmpeg directly.
    let from_file = Media::from_path(input_path.clone(), 11)?;
    assert!(matches!(&from_file.source, Source::File(..)));
    // 2) Bytes source.
    let from_bytes = Media {
        info: Info {
            id: 22,
            name: "bytes.gif".into(),
            ext: "gif".into(),
            size,
        },
        source: Source::Bytes(Arc::new(gif.clone())),
    };
    // 3) Legacy Board source (Mutex<File>).
    let board_gif = dir.path().join("board.gif");
    fs::write(&board_gif, &gif)?;
    let from_board = Media {
        info: Info {
            id: 33,
            name: "board.gif".into(),
            ext: "gif".into(),
            size,
        },
        source: Source::Board(
            Arc::new(std::sync::Mutex::new(fs::File::open(&board_gif)?)),
            0,
        ),
    };
    // 4) Shared source from a loaded .rboard archive.
    let board_path = dir.path().join("proxy.rboard");
    let store = Store::default();
    store.lock().unwrap().insert(
        1,
        Media {
            info: Info {
                id: 1,
                name: "embedded.gif".into(),
                ext: "gif".into(),
                size,
            },
            source: Source::Bytes(Arc::new(gif.clone())),
        },
    );
    let scene: Scene = serde_json::from_value(json!({
        "items": [{"id": 1, "asset": 1, "x": 0, "y": 0, "w": 320, "h": 180}],
        "camera": [0, 0, 1]
    }))?;
    scene::save(&board_path, scene, &store)?;
    let from_shared = scene::load(&board_path)?.assets.remove(0);
    assert!(matches!(&from_shared.source, Source::Shared(..)));
    // 5) Database source from a wrapped PureRef 2 SQLite database.
    let database = dir.path().join("proxy.db");
    {
        let db = rusqlite::Connection::open(&database)?;
        db.execute_batch("CREATE TABLE images(id INTEGER PRIMARY KEY,data BLOB);")?;
        db.execute("INSERT INTO images VALUES(1,?)", [&gif])?;
    }
    let prefix_len = 4096;
    let mut sqlite = fs::read(&database)?;
    let sqlite_size = sqlite.len() as u64;
    let prefix = sqlite[..prefix_len].to_vec();
    sqlite[..prefix_len].fill(0);
    sqlite.extend_from_slice(&prefix);
    let pur_path = dir.path().join("proxy.pur");
    fs::write(&pur_path, &sqlite)?;
    let db = Arc::new(pur::PurFile::new(
        fs::File::open(&pur_path)?,
        prefix,
        sqlite_size,
    ));
    let from_database = Media {
        info: Info {
            id: 55,
            name: "db.gif".into(),
            ext: "gif".into(),
            size,
        },
        source: Source::Database(db, 1, None),
    };

    let mut first: Option<Vec<u8>> = None;
    for (label, media) in [
        ("file", &from_file),
        ("bytes", &from_bytes),
        ("board", &from_board),
        ("shared", &from_shared),
        ("database", &from_database),
    ] {
        let started = std::time::Instant::now();
        let bytes = proxy::render(media, "360")?;
        eprintln!(
            "gif proxy {label}: {} bytes in {:?}",
            bytes.len(),
            started.elapsed()
        );
        assert!(gif_dimensions(&bytes).is_some(), "{label}");
        match &first {
            None => first = Some(bytes),
            Some(expected) => assert_eq!(&bytes, expected, "{label}"),
        }
    }
    let proxy_bytes = first.unwrap();
    assert_eq!(gif_dimensions(&proxy_bytes), Some((360, 202)));
    // One FFmpeg run served five source kinds and five different asset ids.
    assert_eq!(proxy::generations(), 1);
    let entries: Vec<_> = fs::read_dir(&cache)?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        entries[0].len() == 72 && entries[0].ends_with("-360.gif"),
        "{entries:?}"
    );
    assert_eq!(fs::read(cache.join(&entries[0]))?, proxy_bytes);
    Ok(())
}

#[test]
fn gif_proxy_concurrent_requests_generate_once() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    if !proxy_ffmpeg_available() {
        eprintln!("skipping gif proxy concurrency test: FFmpeg is unavailable");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    proxy::use_cache_dir(&dir.path().join("cache"));
    proxy::reset_stats();
    let Some(gif) = proxy_input_gif(
        &dir.path().join("concurrent.gif"),
        "testsrc2=size=480x270:rate=24:duration=0.5",
    ) else {
        eprintln!("skipping gif proxy concurrency test: FFmpeg could not encode the sample");
        return Ok(());
    };
    let media = Media {
        info: Info {
            id: 7,
            name: "concurrent.gif".into(),
            ext: "gif".into(),
            size: gif.len() as u64,
        },
        source: Source::Bytes(Arc::new(gif)),
    };
    let barrier = std::sync::Barrier::new(8);
    let results: Vec<Vec<u8>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let media = &media;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    proxy::render(media, "360").unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    assert_eq!(results.len(), 8);
    assert!(gif_dimensions(&results[0]).is_some());
    assert!(results.iter().all(|bytes| bytes == &results[0]));
    assert_eq!(
        proxy::generations(),
        1,
        "a single leader must run FFmpeg for all concurrent requests"
    );
    Ok(())
}

#[test]
fn gif_hd_tier_supports_bounded_reads_without_regeneration() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    let dir = tempfile::tempdir()?;
    proxy::use_gif_ladder_cache_dir(dir.path());
    proxy::reset_stats();
    let item = Media {
        info: Info {
            id: 42,
            name: "sample.gif".into(),
            ext: "gif".into(),
            size: 14,
        },
        source: Source::Bytes(Arc::new(b"GIF89a12345678".to_vec())),
    };
    let key = proxy::image_cache_key(&item, &mut Vec::new())?;
    let mut bytes = b"GIF89a".to_vec();
    let cap = 4 * 1024 * 1024;
    bytes.resize(cap + 127, 83);
    bytes[cap] = 99;
    fs::write(dir.path().join(format!("{key}-960.gif")), &bytes)?;
    let store = Store::default();
    store.lock().unwrap().insert(42, item);
    let req = || Request::builder().uri("/media/42?proxy=960");
    let head = serve(req().method("HEAD").body(vec![])?, &store)?;
    assert!(head.body().is_empty());
    assert_eq!(head.headers()["content-length"], bytes.len().to_string());
    let first = serve(req().header("range", "bytes=0-").body(vec![])?, &store)?;
    assert_eq!(first.status(), 206);
    assert_eq!(first.headers()["content-type"], "image/gif");
    assert_eq!(first.body(), &bytes[..cap]);
    let last = serve(
        req()
            .header("range", format!("bytes={cap}-"))
            .body(vec![])?,
        &store,
    )?;
    assert_eq!(last.body(), &bytes[cap..]);
    assert_eq!(proxy::generations(), 0);
    Ok(())
}

#[test]
fn gif_proxy_endpoint_serves_cached_gif_and_recovers_from_damage() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    if !proxy_ffmpeg_available() {
        eprintln!("skipping gif proxy endpoint test: FFmpeg is unavailable");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("cache");
    proxy::use_cache_dir(&cache);
    proxy::reset_stats();
    let Some(gif) = proxy_input_gif(
        &dir.path().join("endpoint.gif"),
        "testsrc2=size=640x360:rate=24:duration=0.5",
    ) else {
        eprintln!("skipping gif proxy endpoint test: FFmpeg could not encode the sample");
        return Ok(());
    };
    let store = Store::default();
    store.lock().unwrap().insert(
        42,
        Media {
            info: Info {
                id: 42,
                name: "endpoint.gif".into(),
                ext: "gif".into(),
                size: gif.len() as u64,
            },
            source: Source::Bytes(Arc::new(gif.clone())),
        },
    );
    store.lock().unwrap().insert(
        43,
        Media {
            info: Info {
                id: 43,
                name: "plain.png".into(),
                ext: "png".into(),
                size: 8,
            },
            source: Source::Bytes(Arc::new(vec![0u8; 8])),
        },
    );
    let request = |uri: &str| -> Result<wry::http::Response<Vec<u8>>> {
        Ok(serve(Request::builder().uri(uri).body(vec![])?, &store)?)
    };
    let cold = std::time::Instant::now();
    let first = request("/media/42?proxy=360")?;
    let cold_elapsed = cold.elapsed();
    assert_eq!(first.status(), 200);
    assert_eq!(first.headers()["content-type"], "image/gif");
    assert_eq!(
        first.headers()["content-length"],
        first.body().len().to_string()
    );
    assert_eq!(first.headers()["cache-control"], "no-store");
    let proxy_bytes = first.body().clone();
    assert_eq!(gif_dimensions(&proxy_bytes), Some((360, 202)));
    let delays = gif_frame_delays(&proxy_bytes);
    assert!(delays.len() >= 5, "expected an animated proxy: {delays:?}");
    assert!(
        delays.iter().all(|delay| (6..=7).contains(delay)),
        "15 fps delays: {delays:?}"
    );
    assert!(
        proxy_bytes.windows(11).any(|w| w == b"NETSCAPE2.0"),
        "the proxy must loop forever"
    );
    assert_eq!(proxy::generations(), 1);

    let warm = std::time::Instant::now();
    let second = request("/media/42?proxy=360")?;
    let warm_elapsed = warm.elapsed();
    assert_eq!(second.status(), 200);
    assert_eq!(second.headers()["content-type"], "image/gif");
    assert_eq!(second.body(), &proxy_bytes);
    assert_eq!(proxy::generations(), 1, "warm request must not run FFmpeg");

    // Reloading renumbers asset ids; the content hash still hits the cache.
    let reloaded = Store::default();
    reloaded.lock().unwrap().insert(
        7,
        Media {
            info: Info {
                id: 7,
                name: "renamed.gif".into(),
                ext: "gif".into(),
                size: gif.len() as u64,
            },
            source: Source::Bytes(Arc::new(gif.clone())),
        },
    );
    let res = serve(
        Request::builder().uri("/media/7?proxy=360").body(vec![])?,
        &reloaded,
    )?;
    assert_eq!(res.body(), &proxy_bytes);
    assert_eq!(
        proxy::generations(),
        1,
        "the cache key must not depend on the asset id"
    );

    // HEAD reports the proxy size without a body.
    let head = serve(
        Request::builder()
            .method("HEAD")
            .uri("/media/42?proxy=360")
            .body(vec![])?,
        &store,
    )?;
    assert_eq!(head.status(), 200);
    assert_eq!(
        head.headers()["content-length"],
        proxy_bytes.len().to_string()
    );
    assert!(head.body().is_empty());

    for bad in [
        "/media/42?proxy=720",
        "/media/42?proxy=abc",
        "/media/42?proxy=",
        "/media/43?proxy=360",
    ] {
        assert!(
            serve(Request::builder().uri(bad).body(vec![])?, &store).is_err(),
            "{bad}"
        );
    }

    // A damaged cache entry is never served: it is replaced by a fresh encode.
    let entries: Vec<PathBuf> = fs::read_dir(&cache)?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    fs::write(&entries[0], b"damaged cache")?;
    let repaired = request("/media/42?proxy=360")?;
    assert_eq!(repaired.status(), 200);
    assert_eq!(repaired.body(), &proxy_bytes);
    assert_eq!(proxy::generations(), 2);
    assert_eq!(fs::read(&entries[0])?, proxy_bytes);

    // A corrupt GIF fails and leaves neither a cache entry nor a temp file.
    let broken = b"this is not a gif at all".to_vec();
    store.lock().unwrap().insert(
        44,
        Media {
            info: Info {
                id: 44,
                name: "broken.gif".into(),
                ext: "gif".into(),
                size: broken.len() as u64,
            },
            source: Source::Bytes(Arc::new(broken)),
        },
    );
    assert!(
        serve(
            Request::builder().uri("/media/44?proxy=360").body(vec![])?,
            &store
        )
        .is_err()
    );
    let leftovers: Vec<String> = fs::read_dir(&cache)?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        leftovers,
        vec![
            entries[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        ],
        "{leftovers:?}"
    );
    assert_eq!(proxy::generations(), 3);

    eprintln!(
        "gif proxy 640x360 -> 360p: cold {cold_elapsed:?}, warm {warm_elapsed:?}, {} bytes",
        proxy_bytes.len()
    );
    Ok(())
}

#[test]
fn gif_proxy_limits_concurrent_generations() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    if !proxy_ffmpeg_available() {
        eprintln!("skipping gif proxy semaphore test: FFmpeg is unavailable");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    proxy::use_cache_dir(&dir.path().join("cache"));
    proxy::reset_stats();
    let sizes = [
        "320x180", "400x224", "480x270", "560x314", "640x360", "720x404",
    ];
    let mut media = Vec::new();
    for (index, size) in sizes.iter().enumerate() {
        let source = format!("testsrc2=size={size}:rate=24:duration=0.3");
        let Some(gif) = proxy_input_gif(&dir.path().join(format!("s{index}.gif")), &source) else {
            eprintln!("skipping gif proxy semaphore test: FFmpeg could not encode samples");
            return Ok(());
        };
        media.push(Media {
            info: Info {
                id: index as u64 + 1,
                name: format!("s{index}.gif"),
                ext: "gif".into(),
                size: gif.len() as u64,
            },
            source: Source::Bytes(Arc::new(gif)),
        });
    }
    let barrier = std::sync::Barrier::new(media.len());
    let results: Vec<Vec<u8>> = thread::scope(|scope| {
        let handles: Vec<_> = media
            .iter()
            .map(|media| {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    proxy::render(media, "360").unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    assert_eq!(results.len(), sizes.len());
    for bytes in &results {
        assert_eq!(gif_dimensions(bytes).map(|dims| dims.0), Some(360));
        assert!(gif_dimensions(bytes).is_some());
    }
    assert_eq!(proxy::generations(), sizes.len());
    let peak = proxy::peak_active();
    eprintln!(
        "gif proxy peak concurrent encoders: {peak} (limit {})",
        proxy::MAX_GENERATORS
    );
    assert!(
        (1..=proxy::MAX_GENERATORS).contains(&peak),
        "peak {peak} exceeds the generator limit"
    );
    Ok(())
}

#[test]
fn gif_meta_endpoint_returns_lightweight_timeline() -> Result<()> {
    if !proxy_ffmpeg_available() {
        eprintln!("skipping gif meta endpoint test: FFmpeg is unavailable");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let Some(gif) = proxy_input_gif(
        &dir.path().join("meta.gif"),
        "testsrc2=size=640x360:rate=24:duration=0.5",
    ) else {
        eprintln!("skipping gif meta endpoint test: FFmpeg could not encode the sample");
        return Ok(());
    };
    let store = Store::default();
    store.lock().unwrap().insert(
        5,
        Media {
            info: Info {
                id: 5,
                name: "meta.gif".into(),
                ext: "gif".into(),
                size: gif.len() as u64,
            },
            source: Source::Bytes(Arc::new(gif.clone())),
        },
    );
    let res = serve(
        Request::builder().uri("/media/5?meta").body(vec![])?,
        &store,
    )?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "application/json");
    assert_eq!(
        res.headers()["content-length"],
        res.body().len().to_string()
    );
    assert!(
        res.body().len() < 4096,
        "the timeline must be small: {} bytes",
        res.body().len()
    );
    let value: serde_json::Value = serde_json::from_slice(res.body())?;
    assert_eq!(value["width"], 640);
    assert_eq!(value["height"], 360);
    assert_eq!(value["loops"], 0);
    let times: Vec<f64> = value["times"]
        .as_array()
        .ok_or("missing times")?
        .iter()
        .map(|time| time.as_f64().unwrap())
        .collect();
    // Cross-check against an independent GCE scan of the same GIF.
    let delays: Vec<u32> = gif_frame_delays(&gif)
        .iter()
        .map(|&delay| if delay < 2 { 10 } else { u32::from(delay) })
        .collect();
    assert!(delays.len() >= 8, "expected an animated GIF: {delays:?}");
    let mut expected_times = Vec::new();
    let mut ticks = 0u32;
    for delay in &delays {
        expected_times.push(f64::from(ticks) / 100.0);
        ticks += delay;
    }
    assert_eq!(times.len(), expected_times.len(), "{times:?}");
    for (index, (actual, expected)) in times.iter().zip(&expected_times).enumerate() {
        assert!(
            (actual - expected).abs() < 1e-9,
            "time {index}: {actual} vs {expected}"
        );
    }
    let duration = value["duration"].as_f64().ok_or("missing duration")?;
    assert!((duration - f64::from(ticks) / 100.0).abs() < 1e-9);

    // HEAD reports the same size without a body.
    let head = serve(
        Request::builder()
            .method("HEAD")
            .uri("/media/5?meta")
            .body(vec![])?,
        &store,
    )?;
    assert_eq!(head.status(), 200);
    assert_eq!(
        head.headers()["content-length"],
        res.body().len().to_string()
    );
    assert!(head.body().is_empty());

    // Invalid GIF data is an error, not an empty timeline.
    let broken = b"GIF89a\x01\x00\x01\x00\x00\x00\x00BAD".to_vec();
    store.lock().unwrap().insert(
        6,
        Media {
            info: Info {
                id: 6,
                name: "broken.gif".into(),
                ext: "gif".into(),
                size: broken.len() as u64,
            },
            source: Source::Bytes(Arc::new(broken)),
        },
    );
    assert!(
        serve(
            Request::builder().uri("/media/6?meta").body(vec![])?,
            &store
        )
        .is_err()
    );

    // Unknown query values still serve the original media.
    let full = serve(
        Request::builder().uri("/media/5?other").body(vec![])?,
        &store,
    )?;
    assert_eq!(full.status(), 200);
    assert_eq!(full.body(), &gif);
    Ok(())
}

#[test]
#[ignore = "Requires REFBOARD_TEST_BENCH_GIFS pointing at a directory of benchmark GIFs"]
fn gif_meta_matches_js_timeline_on_benchmark_gifs() -> Result<()> {
    let dir = env::var_os("REFBOARD_TEST_BENCH_GIFS").ok_or("missing REFBOARD_TEST_BENCH_GIFS")?;
    let mut paths: Vec<_> = fs::read_dir(&dir)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "gif"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no GIFs in {dir:?}");
    for path in paths {
        let bytes = fs::read(&path)?;
        let timeline = media::gif_timeline(&bytes)?;
        println!(
            "META\t{}\t{}",
            path.file_name().unwrap().to_string_lossy(),
            serde_json::to_string(&timeline)?
        );
    }
    Ok(())
}

#[test]
#[ignore = "Requires REFBOARD_TEST_BENCH_GIFS pointing at a directory of benchmark GIFs"]
fn gif_proxy_cold_and_warm_on_a_benchmark_gif() -> Result<()> {
    let _serial = PROXY_TEST_LOCK.lock().unwrap();
    let dir = env::var_os("REFBOARD_TEST_BENCH_GIFS").ok_or("missing REFBOARD_TEST_BENCH_GIFS")?;
    let path = fs::read_dir(&dir)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "gif"))
        .min()
        .ok_or("no GIFs in benchmark directory")?;
    let cache = tempfile::tempdir()?;
    proxy::use_cache_dir(&cache.path().join("GifProxy-v1"));
    proxy::reset_stats();
    let media = Media::from_path(path.clone(), 1)?;
    let cold = std::time::Instant::now();
    let first = proxy::render(&media, "360")?;
    let cold_elapsed = cold.elapsed();
    let warm = std::time::Instant::now();
    let second = proxy::render(&media, "360")?;
    let warm_elapsed = warm.elapsed();
    assert_eq!(first, second);
    assert_eq!(gif_dimensions(&first).map(|dims| dims.0), Some(360));
    assert_eq!(proxy::generations(), 1);
    eprintln!(
        "gif proxy real {}: source {} bytes -> proxy {} bytes; cold {cold_elapsed:?}, warm {warm_elapsed:?}",
        path.file_name().unwrap().to_string_lossy(),
        fs::metadata(&path)?.len(),
        first.len()
    );

    let store = Store::default();
    store.lock().unwrap().insert(1, media);
    let meta = std::time::Instant::now();
    let response = serve(
        Request::builder().uri("/media/1?meta").body(vec![])?,
        &store,
    )?;
    eprintln!(
        "gif meta real {}: {} bytes in {:?}",
        path.file_name().unwrap().to_string_lossy(),
        response.body().len(),
        meta.elapsed()
    );
    Ok(())
}
