//! The blog feed reader and the price overlay of the public catalog on inputs the bundled
//! documents never hold: entities, CDATA, look-alike and self-closing elements, a broken tag, an
//! item without a link, and a catalog that is not an object.

use litellm_app::admin::public_catalog::{BlogPost, overlay_prices, parse_rss};
use serde_json::{Map, json};

const FEED: &str = r#"<?xml version="1.0"?>
<rss version="2.0"><channel><title>Blog</title>
<item>
<titles>a look-alike element</titles>
<title>Fish &amp; Chips &quot;new&quot; &apos;x&apos; &#65;&#x42; &bogus; &amp more & less</title>
<link>https://example.test/a</link>
<description><![CDATA[<b>bold</b> &amp; raw]]></description>
<pubDate>Tue, 10 Jun 2025 10:00:00 +0000</pubDate>
<category/>
<category>rust</category>
<category></category>
<category broken
</item>
<item><title>without a link</title></item>
<item><title>odd date</title><link>https://example.test/b</link><pubDate>someday</pubDate></item>
</channel></rss>"#;

#[test]
fn rss_items_decode_entities_unwrap_cdata_and_skip_items_without_a_link() {
    let posts = parse_rss(FEED).unwrap();
    assert_eq!(
        posts,
        [
            BlogPost {
                title: "Fish & Chips \"new\" 'x' AB &bogus; &amp more & less".to_owned(),
                description: "<b>bold</b> &amp; raw".to_owned(),
                date: "2025-06-10".to_owned(),
                url: "https://example.test/a".to_owned(),
                tags: vec!["rust".to_owned()],
            },
            BlogPost {
                title: "odd date".to_owned(),
                description: String::new(),
                date: "someday".to_owned(),
                url: "https://example.test/b".to_owned(),
                tags: Vec::new(),
            },
        ]
    );
}

#[test]
fn rss_without_a_channel_is_refused() {
    assert_eq!(
        parse_rss("<rss><item><title>t</title></item></rss>"),
        Err("the feed has no channel")
    );
}

#[test]
fn price_overlay_leaves_a_catalog_that_is_not_an_object_and_unknown_or_malformed_overrides_alone() {
    let mut overrides = Map::new();
    overrides.insert("gpt-x".to_owned(), json!({"input_cost_per_token": 2}));
    overrides.insert("missing".to_owned(), json!({"input_cost_per_token": 3}));
    overrides.insert("flat".to_owned(), json!(5));
    assert_eq!(overlay_prices(json!([1, 2]), &overrides), json!([1, 2]));
    let catalog = json!({
        "gpt-x": {"input_cost_per_token": 1, "output_cost_per_token": 4},
        "flat": {"input_cost_per_token": 9},
    });
    assert_eq!(
        overlay_prices(catalog, &overrides),
        json!({
            "gpt-x": {"input_cost_per_token": 2, "output_cost_per_token": 4},
            "flat": {"input_cost_per_token": 9},
        })
    );
}
