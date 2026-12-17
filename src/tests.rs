use super::*;
use wry::http::Request;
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
