use folio_cite::{
    BibliographyPlacement, FormattedBibEntry, FormattedDocumentCitations,
    export_bibliography_html, export_bibliography_markdown, export_bibliography_plain_text,
};

fn sample_formatted(placement: BibliographyPlacement) -> FormattedDocumentCitations {
    FormattedDocumentCitations {
        placement,
        heading_title: "Works Cited".into(),
        managed_markdown: String::new(),
        inline_labels: vec!["(Bringhurst 2004)".into()],
        inline_markdown_labels: vec!["(Bringhurst 2004)".into()],
        entries: vec![
            FormattedBibEntry {
                cite_key: "bringhurst_2004".into(),
                number: 1,
                formatted_text: "Bringhurst, Robert. The Elements of Typographic Style. 2004.".into(),
                formatted_markdown: "Bringhurst, Robert. *The Elements of Typographic Style*. 2004."
                    .into(),
            },
            FormattedBibEntry {
                cite_key: "knuth_1984".into(),
                number: 2,
                formatted_text: "Knuth, Donald. The TeXbook <1984> & Notes.".into(),
                formatted_markdown: String::new(),
            },
        ],
    }
}

#[test]
fn bibliography_exporters_format_markdown_html_and_plain_text_for_bibliography_and_footnotes() {
    let bib = sample_formatted(BibliographyPlacement::Bibliography);
    let md = export_bibliography_markdown(&bib);
    assert!(md.starts_with("## Works Cited\n\n"));
    assert!(md.contains("*The Elements of Typographic Style*"));
    assert!(md.contains("Knuth, Donald. The TeXbook <1984> & Notes."));

    let html = export_bibliography_html(&bib, "Works Cited");
    assert!(html.contains("<h2>Works Cited</h2>"));
    assert!(html.contains("<li>Bringhurst, Robert."));
    assert!(html.contains("The TeXbook &lt;1984&gt; &amp; Notes."));

    let txt = export_bibliography_plain_text(&bib);
    assert!(txt.starts_with("Works Cited\n\n"));
    assert!(txt.contains("Bringhurst, Robert. The Elements of Typographic Style. 2004."));
    assert!(txt.contains("Knuth, Donald. The TeXbook <1984> & Notes."));

    let foot = sample_formatted(BibliographyPlacement::Footnote);
    let foot_md = export_bibliography_markdown(&foot);
    assert!(foot_md.contains("[^1]: Bringhurst, Robert. *The Elements of Typographic Style*. 2004."));
    assert!(foot_md.contains("[^2]: Knuth, Donald. The TeXbook <1984> & Notes."));

    let foot_txt = export_bibliography_plain_text(&foot);
    assert!(foot_txt.contains("1. Bringhurst, Robert."));
    assert!(foot_txt.contains("2. Knuth, Donald."));
}
