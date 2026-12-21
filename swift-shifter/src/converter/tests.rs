#[test]
fn test_find_pymupdf4llm_python_does_not_panic() {
    let _result = crate::converter::document::find_pymupdf4llm_python();
}

#[test]
fn test_merge_pdfs_requires_at_least_two_inputs() {
    let result = crate::converter::document::merge_pdfs(&[], None);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("at least 2"));

    let result = crate::converter::document::merge_pdfs(&["/tmp/a.pdf".to_string()], None);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("at least 2"));
}

#[test]
fn test_trim_output_path_appends_trim_suffix() {
    let out = crate::converter::media::trim_output_path("/home/user/interview.mp3", None).unwrap();
    assert_eq!(
        out.file_name().unwrap().to_str().unwrap(),
        "interview-trim.mp3"
    );
    assert_eq!(out.parent().unwrap(), std::path::Path::new("/home/user"));
}

#[test]
fn test_trim_output_path_uses_output_dir() {
    let out = crate::converter::media::trim_output_path("/home/user/clip.mp4", Some("/tmp/output"))
        .unwrap();
    assert_eq!(out.file_name().unwrap().to_str().unwrap(), "clip-trim.mp4");
    assert!(out.starts_with("/tmp/output"));
}

#[test]
fn test_csv_does_not_offer_toml() {
    // CSV is always an array of records; TOML has no top-level array-of-tables.
    let formats = crate::converter::detect_output_formats("/tmp/data.csv").unwrap();
    assert!(
        !formats.contains(&"toml".to_string()),
        "csv should not offer toml"
    );
    assert!(formats.contains(&"json".to_string()));
    assert!(formats.contains(&"yaml".to_string()));
}

#[test]
fn test_data_array_to_toml_errors_clearly() {
    let dir = std::env::temp_dir();
    let input = dir.join(format!("ss_arr_{}.json", std::process::id()));
    std::fs::write(&input, r#"[{"a":1},{"a":2}]"#).unwrap();
    let result = crate::converter::data::convert_data(
        input.to_str().unwrap(),
        "toml",
        Some(dir.to_str().unwrap()),
    );
    let _ = std::fs::remove_file(&input);
    let err = result.expect_err("array → toml must fail");
    assert!(
        err.contains("no top-level array"),
        "expected a clear top-level-array message, got: {err}"
    );
}

/// Locks the exact direct-output surface before the graph refactor.
/// macOS values (HEIC offered) — see platform test for the non-macOS delta.
#[test]
#[cfg(target_os = "macos")]
fn test_detect_output_formats_snapshot() {
    use crate::converter::detect_output_formats as d;
    let cases: &[(&str, &[&str])] = &[
        (
            "/x.png",
            &["jpg", "webp", "avif", "gif", "bmp", "tiff", "heic", "pdf"],
        ),
        (
            "/x.jpg",
            &["png", "webp", "avif", "gif", "bmp", "tiff", "heic", "pdf"],
        ),
        (
            "/x.jpeg",
            &["png", "webp", "avif", "gif", "bmp", "tiff", "heic", "pdf"],
        ),
        (
            "/x.webp",
            &["png", "jpg", "avif", "gif", "bmp", "tiff", "heic", "pdf"],
        ),
        (
            "/x.gif",
            &["png", "jpg", "webp", "avif", "bmp", "tiff", "heic", "pdf"],
        ),
        (
            "/x.bmp",
            &["png", "jpg", "webp", "avif", "gif", "tiff", "heic", "pdf"],
        ),
        (
            "/x.tiff",
            &["png", "jpg", "webp", "avif", "gif", "bmp", "heic", "pdf"],
        ),
        // .tif normalizes to tiff in the graph, so the pointless tif->tiff
        // identity conversion is no longer offered (intentional delta).
        (
            "/x.tif",
            &["png", "jpg", "webp", "avif", "gif", "bmp", "heic", "pdf"],
        ),
        ("/x.heic", &["jpg", "png", "tiff", "gif", "bmp", "pdf"]),
        ("/x.heif", &["jpg", "png", "tiff", "gif", "bmp", "pdf"]),
        (
            "/x.mp4",
            &[
                "mov", "mkv", "webm", "avi", "gif", "mp3", "aac", "flac", "ogg", "wav", "opus",
                "m4a",
            ],
        ),
        (
            "/x.mov",
            &[
                "mp4", "mkv", "webm", "avi", "gif", "mp3", "aac", "flac", "ogg", "wav", "opus",
                "m4a",
            ],
        ),
        (
            "/x.mkv",
            &[
                "mp4", "mov", "webm", "avi", "gif", "mp3", "aac", "flac", "ogg", "wav", "opus",
                "m4a",
            ],
        ),
        (
            "/x.webm",
            &[
                "mp4", "mov", "mkv", "avi", "gif", "mp3", "aac", "flac", "ogg", "wav", "opus",
                "m4a",
            ],
        ),
        (
            "/x.avi",
            &[
                "mp4", "mov", "mkv", "webm", "gif", "mp3", "aac", "flac", "ogg", "wav", "opus",
                "m4a",
            ],
        ),
        ("/x.mp3", &["aac", "flac", "ogg", "wav", "opus", "m4a"]),
        ("/x.aac", &["mp3", "flac", "ogg", "wav", "opus", "m4a"]),
        ("/x.flac", &["mp3", "aac", "ogg", "wav", "opus", "m4a"]),
        ("/x.ogg", &["mp3", "aac", "flac", "wav", "opus", "m4a"]),
        ("/x.wav", &["mp3", "aac", "flac", "ogg", "opus", "m4a"]),
        ("/x.opus", &["mp3", "aac", "flac", "ogg", "wav", "m4a"]),
        ("/x.m4a", &["mp3", "aac", "flac", "ogg", "wav", "opus"]),
        ("/x.json", &["yaml", "toml", "csv"]),
        ("/x.yaml", &["json", "toml", "csv"]),
        ("/x.yml", &["json", "toml", "csv"]),
        ("/x.toml", &["json", "yaml", "csv"]),
        ("/x.csv", &["json", "yaml"]),
        (
            "/x.md",
            &[
                "txt", "html", "pdf", "tex", "typst", "epub", "rtf", "odt", "docx",
            ],
        ),
        (
            "/x.markdown",
            &[
                "txt", "html", "pdf", "tex", "typst", "epub", "rtf", "odt", "docx",
            ],
        ),
        (
            "/x.txt",
            &[
                "md", "html", "pdf", "tex", "typst", "epub", "rtf", "odt", "docx",
            ],
        ),
        (
            "/x.tex",
            &["md", "html", "pdf", "typst", "rtf", "odt", "docx"],
        ),
        (
            "/x.latex",
            &["md", "html", "pdf", "typst", "rtf", "odt", "docx"],
        ),
        (
            "/x.typst",
            &[
                "md", "html", "pdf", "tex", "txt", "epub", "rtf", "odt", "docx",
            ],
        ),
        (
            "/x.typ",
            &[
                "md", "html", "pdf", "tex", "txt", "epub", "rtf", "odt", "docx",
            ],
        ),
        (
            "/x.epub",
            &[
                "pdf", "md", "html", "txt", "typst", "tex", "rtf", "odt", "docx",
            ],
        ),
        (
            "/x.mobi",
            &[
                "epub", "pdf", "md", "html", "txt", "typst", "tex", "rtf", "odt", "docx",
            ],
        ),
        ("/x.pdf", &["epub", "html", "md"]),
    ];
    for (path, expected) in cases {
        let mut got = d(path).unwrap();
        let mut want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        got.sort();
        want.sort();
        assert_eq!(got, want, "direct formats for {path} changed");
    }
    assert!(d("/x.xyz").is_err(), "unknown extension must error");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn test_heic_absent_off_macos() {
    use crate::converter::detect_output_formats as d;
    // HEIC output is offered only on macOS (sips).
    assert!(!d("/x.png").unwrap().contains(&"heic".to_string()));
    // HEIC input has only MacOnly edges, so off-macOS it is an unsupported type.
    assert!(d("/x.heic").is_err());
}

#[test]
fn test_find_path_direct_is_two_nodes() {
    let p = crate::converter::graph::find_path("json", "yaml").unwrap();
    assert_eq!(p, vec!["json".to_string(), "yaml".to_string()]);
}

#[test]
fn test_find_path_multi_hop_png_to_epub() {
    // png has no direct edge to epub; must go through pdf.
    let p = crate::converter::graph::find_path("png", "epub").unwrap();
    assert!(p.len() > 2, "expected a chain, got {p:?}");
    assert_eq!(p.first().unwrap(), &"png");
    assert_eq!(p.last().unwrap(), &"epub");
    for w in p.windows(2) {
        assert!(
            crate::converter::graph::route_hop(&w[0], &w[1]).is_some(),
            "hop {:?}->{:?} not routable",
            w[0],
            w[1]
        );
    }
}

/// Regression for #195: AVIF is written but can't be decoded. A `.avif`
/// file says so and nothing routes from it, and images still convert to it.
#[test]
fn test_avif_is_an_output_only() {
    use crate::converter::graph::{detect_with_chains, edges, find_path};
    let why = "AVIF files can't be read yet";
    for err in [
        crate::converter::detect_output_formats("/x.avif").unwrap_err(),
        detect_with_chains("/x.AVIF").unwrap_err(),
        crate::converter::refuse_dropped("avif", "png").unwrap_err(),
    ] {
        assert!(err.starts_with(why), "{err}");
    }
    assert!(crate::converter::refuse_dropped("png", "avif").is_ok());
    assert!(find_path("avif", "png").is_none());
    assert!(edges().iter().all(|e| e.from != "avif"));
    assert_eq!(
        find_path("png", "avif").unwrap(),
        ["png".to_string(), "avif".to_string()]
    );
}

/// Regression for #133 and #135: MOBI output went with Calibre, and asking
/// for it says so, but a `.mobi` file is read natively again and offers
/// every document format.
#[test]
fn test_mobi_is_read_but_not_written() {
    use crate::converter::graph::{Hop, detect_with_chains, direct_targets, find_path, route_hop};
    let why = "Converting to MOBI isn't supported any more";
    for err in [
        crate::converter::refuse_dropped("epub", "mobi").unwrap_err(),
        crate::converter::refuse_dropped("mobi", "mobi").unwrap_err(),
    ] {
        assert!(err.starts_with(why), "{err}");
    }
    assert!(crate::converter::refuse_dropped("mobi", "pdf").is_ok());
    for from in ["pdf", "epub", "png", "md", "mobi"] {
        assert!(find_path(from, "mobi").is_none(), "{from} -> mobi");
    }
    for e in crate::converter::graph::edges() {
        assert!(e.to != "mobi", "{} -> {}", e.from, e.to);
    }
    let mut direct = direct_targets("mobi");
    direct.sort();
    assert_eq!(
        direct,
        [
            "docx", "epub", "html", "md", "odt", "pdf", "rtf", "tex", "txt", "typst"
        ]
    );
    for to in &direct {
        assert_eq!(
            route_hop("mobi", to),
            Some(Hop::DocumentNative),
            "mobi->{to}"
        );
    }
    assert_eq!(detect_with_chains("/x.MOBI").unwrap().direct.len(), 10);
    // Other unknown types keep their message.
    assert_eq!(
        crate::converter::detect_output_formats("/x.xyz").unwrap_err(),
        "Unsupported file type: .xyz"
    );
}

#[test]
fn test_find_path_normalizes_aliases() {
    let p = crate::converter::graph::find_path("jpeg", "png").unwrap();
    assert_eq!(p, vec!["jpg".to_string(), "png".to_string()]);
}

#[test]
fn test_find_path_accepts_typ_extension() {
    // `.typ` is Typst's real extension; it must route like `.typst`.
    let p = crate::converter::graph::find_path("typ", "pdf").unwrap();
    assert_eq!(p, vec!["typst".to_string(), "pdf".to_string()]);
}

#[test]
fn test_find_path_unreachable_returns_none() {
    assert!(crate::converter::graph::find_path("csv", "toml").is_none());
}

#[test]
fn test_find_path_prefers_cheaper_route() {
    let p = crate::converter::graph::find_path("png", "tiff").unwrap();
    assert_eq!(p, vec!["png".to_string(), "tiff".to_string()]);
}

#[test]
fn test_route_hop_covers_every_satisfiable_edge() {
    // The core guarantee: nothing the table offers is unhandled by the dispatcher.
    for e in crate::converter::graph::edges() {
        if e.cond.satisfied() {
            assert!(
                crate::converter::graph::route_hop(e.from, e.to).is_some(),
                "edge {}->{} is offered but route_hop returns None",
                e.from,
                e.to
            );
        }
    }
}

#[test]
fn test_no_chain_passes_through_plain_text() {
    // Plain-text output warns of nothing it drops (it's meant to keep only
    // the text), so a chain through it would drop formatting unreported.
    use crate::converter::graph::{edges, shortest_paths};
    for e in edges() {
        for (target, route) in shortest_paths(e.from) {
            assert!(
                !route[1..route.len() - 1].contains(&"txt".to_string()),
                "{} -> {target} goes through txt: {route:?}",
                e.from
            );
        }
    }
}

#[test]
fn test_detect_with_chains_png_offers_chained_epub() {
    let r = crate::converter::graph::detect_with_chains("/x.png").unwrap();
    // direct still includes a 1-hop target
    assert!(r.direct.contains(&"pdf".to_string()));
    // epub is NOT direct from png
    assert!(!r.direct.contains(&"epub".to_string()));
    // ...but appears as a chained target with a route through pdf
    let epub = r
        .chained
        .iter()
        .find(|c| c.format == "epub")
        .expect("epub should be a chained target for png");
    assert!(epub.hops >= 2);
    assert_eq!(epub.route.first().unwrap(), "png");
    assert_eq!(epub.route.last().unwrap(), "epub");
    // chained never repeats a direct target
    for c in &r.chained {
        assert!(
            !r.direct.contains(&c.format),
            "{} is both direct and chained",
            c.format
        );
    }
}

#[test]
fn test_video_to_audio_is_direct_edge() {
    let formats = crate::converter::detect_output_formats("/x.mp4").unwrap();
    for audio in ["mp3", "aac", "flac", "ogg", "wav", "opus", "m4a"] {
        assert!(
            formats.contains(&audio.to_string()),
            "mp4 should offer {audio}"
        );
        assert!(
            crate::converter::graph::route_hop("mp4", audio).is_some(),
            "mp4->{audio} not routable"
        );
    }
}

#[test]
fn test_chain_output_dir_prefers_configured_dir() {
    let dir = crate::converter::chain_output_dir("/in/doc.md", Some("/out"));
    assert_eq!(dir, "/out");
}

#[test]
fn test_chain_output_dir_defaults_to_original_input_dir() {
    let dir = crate::converter::chain_output_dir("/in/doc.md", None);
    assert_eq!(dir, "/in");
}

#[test]
fn test_chain_output_dir_bare_filename_uses_cwd() {
    let dir = crate::converter::chain_output_dir("doc.md", None);
    assert_eq!(dir, ".");
}

/// A made-up warning, `count` of them.
fn lost(count: usize) -> crate::converter::Warning {
    crate::converter::Warning {
        one: "thing was lost",
        many: "things were lost",
        count,
        line: None,
        detail: None,
    }
}

#[test]
fn test_chains_keep_what_every_hop_left_out() {
    use crate::converter::Converted;
    let hop = |output: &str, warnings| Converted {
        output: output.into(),
        warnings,
    };
    let done = Converted::whole("/in/doc.typ".into())
        .then(hop("/tmp/doc.md", vec![lost(1)]))
        .then(hop("/tmp/doc.epub", Vec::new()))
        .then(hop("/out/doc.epub", vec![lost(2)]));
    assert_eq!(done, hop("/out/doc.epub", vec![lost(1), lost(2)]));
}

#[test]
fn test_converted_reaches_the_ui_with_its_messages() {
    let converted = crate::converter::Converted {
        output: "/out/doc.tex".into(),
        warnings: vec![lost(2)],
    };
    assert_eq!(
        serde_json::to_value(&converted).unwrap(),
        serde_json::json!({
            "output": "/out/doc.tex",
            "warnings": [{ "message": "2 things were lost", "count": 2, "line": null }],
        })
    );
}

#[test]
fn test_detect_with_chains_unknown_errors() {
    assert!(crate::converter::graph::detect_with_chains("/x.xyz").is_err());
}

#[test]
fn test_native_engine_routes_md_txt_html_hops() {
    use crate::converter::graph::{Hop, route_hop};
    for (from, to) in [
        ("md", "html"),
        ("md", "txt"),
        ("txt", "md"),
        ("txt", "html"),
        ("html", "md"),
        ("html", "txt"),
        ("md", "pdf"),
        ("txt", "pdf"),
        ("html", "pdf"),
        ("md", "typst"),
        ("html", "typst"),
        ("md", "epub"),
        ("txt", "epub"),
        ("html", "epub"),
        ("epub", "md"),
        ("epub", "html"),
        ("epub", "pdf"),
        ("epub", "txt"),
        ("epub", "typst"),
        ("md", "tex"),
        ("txt", "tex"),
        ("html", "tex"),
        ("epub", "tex"),
        ("typst", "md"),
        ("typst", "html"),
        ("typst", "tex"),
        ("typst", "epub"),
        ("typst", "txt"),
        ("typst", "pdf"),
        ("tex", "html"),
        ("tex", "md"),
        ("tex", "pdf"),
        ("tex", "typst"),
    ] {
        assert_eq!(
            route_hop(from, to),
            Some(Hop::DocumentNative),
            "{from}->{to}"
        );
    }
}

#[test]
fn test_html_is_an_input_only() {
    use crate::converter::graph::{direct_targets, find_path, normalize_ext};
    assert_eq!(normalize_ext("htm"), "html");
    let mut direct = direct_targets("html");
    direct.sort();
    assert_eq!(
        direct,
        [
            "docx", "epub", "md", "odt", "pdf", "rtf", "tex", "txt", "typst"
        ]
    );
    assert_eq!(
        find_path("html", "tex").expect("html reaches tex"),
        ["html", "tex"]
    );
}
