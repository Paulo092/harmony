//! Previews of the links we send in the chat: the page's title,
//! description, site and picture, from its Open Graph tags (or its
//! `<title>`). We fetch them, never whoever receives the message: the site
//! sees only us, who chose the link. The picture goes shrunk, as a JPEG
//! (or a PNG if it has transparency).

use std::time::Duration;

use gtk::gdk_pixbuf::{self, prelude::*};
use gtk::glib;
use harmony_media::session::LinkPreview;
use harmony_protocol::{MAX_PREVIEW_IMAGE_BYTES, image_info, is_link};

const TIMEOUT: Duration = Duration::from_secs(8);
/// Only the page's `<head>` is read, where the tags are, up to this much
/// (YouTube's ends past 800 KB).
const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// The picture is shrunk to fit this.
const IMAGE_WIDTH: i32 = 480;
const IMAGE_HEIGHT: i32 = 270;

/// The preview of `url`, if the page has something to show.
pub async fn fetch(url: &str) -> Option<LinkPreview> {
    if !is_link(url) {
        return None;
    }
    let client = crate::relay::http_client()
        .timeout(TIMEOUT)
        .user_agent(concat!(
            "Mozilla/5.0 (X11; Linux x86_64) Harmony/",
            env!("CARGO_PKG_VERSION"),
            " (link preview)"
        ))
        .build()
        .inspect_err(|err| tracing::warn!("cannot fetch link previews: {err}"))
        .ok()?;
    let response = client
        .get(url)
        .header("accept", "text/html,application/xhtml+xml")
        .header("accept-language", "pt-BR,pt;q=0.9,en;q=0.5")
        .send()
        .await
        .inspect_err(|err| tracing::debug!(url, "link preview: {err}"))
        .ok()?;
    if !response.status().is_success() || !is_html(&response) {
        tracing::debug!(url, status = %response.status(), "link preview: not a page");
        return None;
    }
    // After redirections: relative picture addresses start from here.
    let page_url = response.url().clone();
    let html = read_head(response).await?;
    let tags = PageTags::parse(&String::from_utf8_lossy(&html));
    let site = tags
        .site
        .clone()
        .or_else(|| {
            page_url
                .host_str()
                .map(|h| h.trim_start_matches("www.").to_owned())
        })
        .unwrap_or_default();
    let image = match tags
        .image
        .as_deref()
        .and_then(|src| page_url.join(src).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https"))
    {
        Some(image_url) => fetch_image(&client, image_url).await,
        None => None,
    };
    let preview = LinkPreview {
        url: url.to_owned(),
        title: tags.title.unwrap_or_default(),
        description: tags.description.unwrap_or_default(),
        site,
        image,
    };
    (!preview.title.trim().is_empty() || !preview.description.trim().is_empty()).then_some(preview)
}

fn is_html(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html") || v.contains("xhtml"))
}

/// The page up to the end of its `<head>` (or [`MAX_PAGE_BYTES`]).
async fn read_head(mut response: reqwest::Response) -> Option<Vec<u8>> {
    const END: &[u8] = b"</head";
    let mut page = Vec::new();
    while page.len() < MAX_PAGE_BYTES {
        let searched = page.len().saturating_sub(END.len());
        match response.chunk().await {
            Ok(Some(chunk)) => page.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(err) => {
                tracing::debug!("link preview: {err}");
                return None;
            }
        }
        if page[searched..]
            .windows(END.len())
            .any(|w| w.eq_ignore_ascii_case(END))
        {
            break;
        }
    }
    page.truncate(MAX_PAGE_BYTES);
    Some(page)
}

/// The body, cut at `max` bytes.
async fn read_up_to(mut response: reqwest::Response, max: usize) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    while body.len() < max {
        match response.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(err) => {
                tracing::debug!("link preview: {err}");
                return None;
            }
        }
    }
    body.truncate(max);
    Some(body)
}

/// The picture at `url`, shrunk and re-encoded; `None` if it is not a PNG,
/// JPEG, GIF or WebP small enough to decode.
async fn fetch_image(client: &reqwest::Client, url: reqwest::Url) -> Option<glib::Bytes> {
    let response = client
        .get(url.clone())
        .header("accept", "image/*")
        .send()
        .await
        .inspect_err(|err| tracing::debug!(%url, "link preview picture: {err}"))
        .ok()?;
    if !response.status().is_success() {
        tracing::debug!(%url, status = %response.status(), "link preview picture: not there");
        return None;
    }
    let bytes = read_up_to(response, MAX_IMAGE_BYTES + 1).await?;
    if bytes.len() > MAX_IMAGE_BYTES || !image_info(&bytes).is_some_and(|i| i.fits()) {
        tracing::debug!(%url, "link preview: picture left out");
        return None;
    }
    let small = tokio::task::spawn_blocking(move || shrink(&bytes))
        .await
        .ok()
        .flatten();
    if small.is_none() {
        tracing::debug!(%url, "link preview picture: cannot shrink it");
    }
    small.map(glib::Bytes::from_owned)
}

/// Decodes the first frame, fits it in [`IMAGE_WIDTH`] × [`IMAGE_HEIGHT`]
/// and encodes it again, within [`MAX_PREVIEW_IMAGE_BYTES`].
fn shrink(bytes: &[u8]) -> Option<Vec<u8>> {
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;
    let (width, height) = (pixbuf.width(), pixbuf.height());
    if width <= 0 || height <= 0 {
        return None;
    }
    let scale = (f64::from(IMAGE_WIDTH) / f64::from(width))
        .min(f64::from(IMAGE_HEIGHT) / f64::from(height))
        .min(1.0);
    let (w, h) = (
        ((f64::from(width) * scale).round() as i32).max(1),
        ((f64::from(height) * scale).round() as i32).max(1),
    );
    let small = pixbuf.scale_simple(w, h, gdk_pixbuf::InterpType::Bilinear)?;
    let encoded = if small.has_alpha() {
        small.save_to_bufferv("png", &[]).ok()?
    } else {
        ["85", "70", "55"].iter().find_map(|quality| {
            small
                .save_to_bufferv("jpeg", &[("quality", quality)])
                .ok()
                .filter(|b| b.len() as u64 <= MAX_PREVIEW_IMAGE_BYTES)
        })?
    };
    (encoded.len() as u64 <= MAX_PREVIEW_IMAGE_BYTES).then_some(encoded)
}

/// What a page says about itself.
#[derive(Debug, Default, PartialEq, Eq)]
struct PageTags {
    title: Option<String>,
    description: Option<String>,
    site: Option<String>,
    image: Option<String>,
}

impl PageTags {
    /// Reads the `<meta>` tags (Open Graph first, then Twitter's, then the
    /// plain ones) and the `<title>`. No scripts run: it is only text.
    fn parse(html: &str) -> Self {
        let mut found: Vec<(String, String)> = Vec::new();
        let lower = html.to_ascii_lowercase();
        let mut from = 0;
        while let Some(start) = lower[from..].find("<meta").map(|i| from + i) {
            let Some(end) = lower[start..].find('>').map(|i| start + i) else {
                break;
            };
            let attrs = attributes(&html[start + 5..end]);
            let key = attrs
                .iter()
                .find(|(k, _)| k == "property" || k == "name")
                .map(|(_, v)| v.to_ascii_lowercase());
            let content = attrs.iter().find(|(k, _)| k == "content").map(|(_, v)| v);
            if let (Some(key), Some(content)) = (key, content) {
                // Some sites encode twice ("&amp;quot;").
                found.push((key, decode_entities(&decode_entities(content))));
            }
            from = end;
        }
        let get = |keys: &[&str]| {
            keys.iter().find_map(|key| {
                found
                    .iter()
                    .find(|(k, v)| k == key && !v.trim().is_empty())
                    .map(|(_, v)| v.trim().to_owned())
            })
        };
        let title_tag = lower.find("<title").and_then(|start| {
            let open = start + lower[start..].find('>')? + 1;
            let close = open + lower[open..].find("</title")?;
            Some(decode_entities(html[open..close].trim())).filter(|t| !t.is_empty())
        });
        Self {
            title: get(&["og:title", "twitter:title"]).or(title_tag),
            description: get(&["og:description", "twitter:description", "description"]),
            site: get(&["og:site_name", "application-name"]),
            image: get(&[
                "og:image:secure_url",
                "og:image",
                "og:image:url",
                "twitter:image",
                "twitter:image:src",
            ]),
        }
    }
}

/// `name="value"` pairs of a tag (names lowercase), quoted or not.
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let Some(eq) = rest.find('=') else {
            break;
        };
        let name = rest[..eq].trim();
        // A bare attribute before this one ("<meta itemprop content=…").
        let name = name.rsplit(char::is_whitespace).next().unwrap_or(name);
        let after = rest[eq + 1..].trim_start();
        let (value, next) = match after.chars().next() {
            Some(quote @ ('"' | '\'')) => match after[1..].find(quote) {
                Some(close) => (&after[1..1 + close], &after[close + 2..]),
                None => break,
            },
            _ => {
                let end = after.find(char::is_whitespace).unwrap_or(after.len());
                (&after[..end], &after[end..])
            }
        };
        out.push((name.to_ascii_lowercase(), value.to_owned()));
        rest = next;
    }
    out
}

/// The common HTML entities: named ones for `&<>"'` and spaces, and numeric
/// ones.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        // Entities are short: a ';' further on is something else.
        let Some(semi) = rest
            .char_indices()
            .take(12)
            .find(|&(_, c)| c == ';')
            .map(|(i, _)| i)
        else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_open_graph_tags() {
        let html = r#"<!doctype html><html><head>
            <title>Fallback</title>
            <meta property="og:title" content="Vídeo &amp; mais">
            <meta name="description" content='Plain'>
            <meta property="og:description" content="Descrição &#233; boa"/>
            <meta property=og:site_name content=YouTube>
            <meta content="https://i.ytimg.com/vi/x/hq.jpg" property="og:image">
            </head>"#;
        assert_eq!(
            PageTags::parse(html),
            PageTags {
                title: Some("Vídeo & mais".into()),
                description: Some("Descrição é boa".into()),
                site: Some("YouTube".into()),
                image: Some("https://i.ytimg.com/vi/x/hq.jpg".into()),
            }
        );
    }

    #[test]
    fn falls_back_to_plain_tags() {
        let html = "<html><head><TITLE> Só o título &lt;3 </TITLE>\
                    <meta name=\"twitter:image\" content=\"/a.png\"></head>";
        let tags = PageTags::parse(html);
        assert_eq!(tags.title.as_deref(), Some("Só o título <3"));
        assert_eq!(tags.description, None);
        assert_eq!(tags.image.as_deref(), Some("/a.png"));
    }

    /// Fetches real pages (needs internet access).
    #[tokio::test]
    #[ignore = "needs internet access"]
    async fn previews_real_pages() {
        for url in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "https://store.steampowered.com/app/620/Portal_2/",
            "https://pt.wikipedia.org/wiki/Boitat%C3%A1",
            "https://g1.globo.com/",
        ] {
            let preview = fetch(url).await;
            eprintln!(
                "{url}\n  {:?}\n",
                preview.as_ref().map(|p| (
                    &p.site,
                    &p.title,
                    p.description.chars().take(60).collect::<String>(),
                    p.image
                        .as_ref()
                        .map(|i| (i.len(), image_info(i).map(|i| (i.width, i.height))))
                ))
            );
        }
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(
            decode_entities("a &amp; b &#x41; &#66; &bogus; & c"),
            "a & b A B &bogus; & c"
        );
    }
}
