use folio_core::{
    BlockData, BlockType, DocumentBuffer, is_video_path, parse_video_markdown,
};

#[test]
fn is_video_path_recognizes_supported_extensions_case_insensitively_with_query_or_fragment() {
    for valid in [
        "clip.mp4",
        "path/to/DEMO.WEBM",
        "movie.mov?raw=1",
        "clip.mkv#t=10",
        "demo.m4v?a=1#frag",
        "sample.ogv",
    ] {
        assert!(is_video_path(valid), "expected {valid} to be video path");
    }
    for invalid in [
        "",
        "photo.png",
        "diagram.svg",
        "video.mp4.txt",
        "mp4",
        "clip.",
    ] {
        assert!(
            !is_video_path(invalid),
            "expected {invalid} NOT to be video path"
        );
    }
}

#[test]
fn parse_video_markdown_handles_html_video_tags_and_markdown_video_links() {
    assert_eq!(
        parse_video_markdown("<video src=\"demo.mp4\" controls></video>"),
        Some((String::new(), "demo.mp4".into()))
    );
    assert_eq!(
        parse_video_markdown(
            "<VIDEO controls title=\"Demo &amp; &quot;Reel&quot;\" src='clips/reel.webm'></VIDEO>"
        ),
        Some(("Demo & \"Reel\"".into(), "clips/reel.webm".into()))
    );
    assert_eq!(
        parse_video_markdown("<video src=\"clip.mov\" alt=\"Preview\" />"),
        Some(("Preview".into(), "clip.mov".into()))
    );
    assert_eq!(
        parse_video_markdown("<video src=unquoted.mp4 controls></video>"),
        Some((String::new(), "unquoted.mp4".into()))
    );
    assert_eq!(
        parse_video_markdown("<video title=\"\" src=\"empty_cap.mp4\"></video>"),
        Some((String::new(), "empty_cap.mp4".into()))
    );
    assert_eq!(
        parse_video_markdown("<video title=\"x\"src=\"tight.mp4\"></video>"),
        Some(("x".into(), "tight.mp4".into()))
    );
    assert_eq!(
        parse_video_markdown("![Walkthrough](assets/demo.mp4)"),
        Some(("Walkthrough".into(), "assets/demo.mp4".into()))
    );
    // Images and malformed video tags must NOT parse as videos.
    assert_eq!(parse_video_markdown("![Diagram](assets/fig1.png)"), None);
    assert_eq!(parse_video_markdown("<video controls></video>"), None);
    assert_eq!(parse_video_markdown("<video src=\"\" controls></video>"), None);
    assert_eq!(parse_video_markdown("<videotape src=\"a.mp4\"></video>"), None);
    assert_eq!(parse_video_markdown("<video src=\"a.mp4\" /> trailing"), None);
    assert_eq!(parse_video_markdown("<video src=\"a.mp4\">extra</video>"), None);
    assert_eq!(parse_video_markdown("<video =broken></video>"), None);
    assert_eq!(parse_video_markdown("<video src=\"unclosed></video>"), None);
    assert_eq!(parse_video_markdown("<video src=></video>"), None);
    assert_eq!(parse_video_markdown("plain text"), None);
}

#[test]
fn video_blocks_round_trip_through_markdown_and_folio_json() {
    let md = "# Demo\n\n<video src=\"clips/intro.mp4\" title=\"Intro &amp; Overview\" controls></video>\n\n![Silent Clip](clips/loop.webm)\n\n![Still](diagram.png)\n";
    let doc = DocumentBuffer::from_markdown(md);
    assert_eq!(doc.block_count(), 4);
    assert_eq!(doc.block(1).data.block_type(), BlockType::Video);
    assert_eq!(doc.block(2).data.block_type(), BlockType::Video);
    assert_eq!(doc.block(3).data.block_type(), BlockType::Image);

    let out_md = doc.to_markdown();
    let reparsed = DocumentBuffer::from_markdown(&out_md);
    assert_eq!(reparsed.block_count(), 4);
    assert_eq!(reparsed.block(1).data, doc.block(1).data);
    assert_eq!(reparsed.block(2).data, doc.block(2).data);
    assert_eq!(reparsed.block(3).data, doc.block(3).data);

    // .folio JSON round-trip preserves Video blocks verbatim.
    let json = doc.to_folio_json().expect("serialize folio");
    let restored = DocumentBuffer::from_folio_json(&json).expect("deserialize folio");
    assert_eq!(restored.block(1).data, doc.block(1).data);

    // BlockType::Video is in insertable_all() and produces default data.
    assert!(BlockType::insertable_all().contains(&BlockType::Video));
    assert_eq!(BlockType::Video.short_badge(), "VID");
    assert!(matches!(
        BlockType::Video.default_data(),
        BlockData::Video { .. }
    ));
}
