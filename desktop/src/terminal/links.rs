//! Only navigable HTTP(S) targets get a pointer, an underline and a click action.
use super::vt::Frame;
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct WebLink {
    pub url: String,
    pub cells: Range<usize>,
}

impl Frame {
    pub(super) fn web_link(&self, at: usize) -> Option<WebLink> {
        let (text, cells) = pico_raster::links::web_candidate(&self.cells, self.cols.into(), at)?;
        let url = url::Url::parse(&text).ok()?;
        (url.has_host() && matches!(url.scheme(), "http" | "https")).then(|| WebLink {
            url: url.into(),
            cells,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::vt::Terminal;
    use super::Frame;

    fn frame(cols: u16, text: &str) -> Frame {
        let mut vt = Terminal::new(cols, 8);
        vt.write(text.as_bytes());
        vt.frame()
    }

    #[test]
    fn hit_test_wraps_and_line_breaks() {
        let link = "https://example.org/test?q=1&b=2#abc";
        let f = frame(10, link);
        for i in 0..link.len() {
            assert_eq!(f.web_link(i).unwrap().cells, 0..link.len());
            assert_eq!(f.web_link(i).as_ref().map(|l| l.url.as_str()), Some(link));
        }
        let f = frame(19, "https://example.org\r\nnext");
        assert_eq!(
            f.web_link(18).as_ref().map(|l| l.url.as_str()),
            Some("https://example.org/")
        );
        assert_eq!(f.web_link(19), None);
    }

    #[test]
    fn web_links_keep_balanced_brackets_and_ignore_punctuation() {
        let link = "http://[::1]:8080/a(b)";
        let f = frame(80, &format!("({link}). 其他"));
        assert_eq!(f.web_link(0), None);
        assert_eq!(f.web_link(1).unwrap().cells, 1..1 + link.len());
        assert_eq!(
            f.web_link(link.len()).as_ref().map(|l| l.url.as_str()),
            Some(link)
        );
        assert_eq!(f.web_link(link.len() + 1), None);
        let f = frame(80, "看：https://example.org/猫。");
        for i in [24, 25] {
            assert_eq!(f.web_link(i).unwrap().cells, 4..26);
            assert_eq!(
                f.web_link(i).as_ref().map(|l| l.url.as_str()),
                Some("https://example.org/%E7%8C%AB")
            );
        }
        assert_eq!(f.web_link(26), None);
    }

    #[test]
    fn rejects_invalid_and_non_web_links() {
        for s in [
            "file:///tmp/a",
            "javascript:alert(1)",
            "https://",
            "http:///bad",
            "https://[abc",
            "http://localhost:70000",
        ] {
            assert_eq!(frame(80, s).web_link(1), None, "{s}");
        }
    }
}
