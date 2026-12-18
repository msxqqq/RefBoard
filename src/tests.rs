use super::*;
use wry::http::Request;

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
#[ignore = "Requires FFmpeg and a local clip"]
fn convert_and_stream() -> Result<()> {
    let path = env::var_os("REFBOARD_TEST_MOVIE").ok_or("missing video")?;
    let mp4 = convert(Media::from_path(PathBuf::from(path), 1)?, 2)?;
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
