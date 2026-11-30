//! Attachments as agents see them: what each one is, never where it lives.
//!
//! A description carries the kind, type, size and caption of an attachment
//! and the reference `get_attachment` takes (the message id, and a card's
//! index for a carousel picture). File paths, download URLs, direct paths and
//! media keys stay in the archive.

use std::path::Path;

use serde_json::{Value, json};

use crate::model::{Content, Media, Message};

/// What an attachment is, in the words agents are given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
    VideoNote,
    Gif,
    VoiceNote,
    Audio,
    Document,
    Sticker,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::VideoNote => "video_note",
            Self::Gif => "gif",
            Self::VoiceNote => "voice_note",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::Sticker => "sticker",
        }
    }

    pub fn is_audio(self) -> bool {
        matches!(self, Self::VoiceNote | Self::Audio)
    }
}

/// One attachment of a message, borrowed from it.
pub struct Attachment<'a> {
    pub kind: Kind,
    pub media: &'a Media,
    /// A carousel card's position; `None` for the message's own attachment.
    pub index: Option<usize>,
    pub caption: Option<&'a str>,
    pub file_name: Option<&'a str>,
    pub seconds: Option<u32>,
    pub pages: Option<u32>,
    pub animated: bool,
}

impl Attachment<'_> {
    /// The downloaded file, when it is still there.
    pub fn file(&self) -> Option<&Path> {
        self.media.path.as_deref().filter(|path| path.is_file())
    }
}

fn caption(caption: &Option<String>) -> Option<&str> {
    caption
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Every attachment `content` carries, in order.
pub fn attachments(content: &Content) -> Vec<Attachment<'_>> {
    let one = |kind, media| Attachment {
        kind,
        media,
        index: None,
        caption: None,
        file_name: None,
        seconds: None,
        pages: None,
        animated: false,
    };
    match content {
        Content::Image {
            caption: c, media, ..
        } => vec![Attachment {
            caption: caption(c),
            ..one(Kind::Image, media)
        }],
        Content::Video {
            caption: c,
            media,
            seconds,
            gif,
            note,
        } => vec![Attachment {
            caption: caption(c),
            seconds: *seconds,
            animated: *gif,
            ..one(
                if *gif {
                    Kind::Gif
                } else if *note {
                    Kind::VideoNote
                } else {
                    Kind::Video
                },
                media,
            )
        }],
        Content::Audio {
            media,
            seconds,
            voice_note,
            ..
        } => vec![Attachment {
            seconds: *seconds,
            ..one(
                if *voice_note {
                    Kind::VoiceNote
                } else {
                    Kind::Audio
                },
                media,
            )
        }],
        Content::Document {
            media,
            file_name,
            caption: c,
            pages,
        } => vec![Attachment {
            caption: caption(c),
            file_name: Some(file_name.as_str()).filter(|name| !name.trim().is_empty()),
            pages: *pages,
            ..one(Kind::Document, media)
        }],
        Content::Sticker { media, animated } => vec![Attachment {
            animated: *animated,
            ..one(Kind::Sticker, media)
        }],
        Content::Interactive {
            card: Some(card), ..
        } => card
            .image
            .iter()
            .map(|media| one(Kind::Image, media))
            .chain(
                card.carousel
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        item.image.as_ref().map(|media| Attachment {
                            index: Some(index),
                            ..one(Kind::Image, media)
                        })
                    }),
            )
            .collect(),
        _ => Vec::new(),
    }
}

/// The attachment `index` names in `content`: the message's own for `None`,
/// a carousel card's picture otherwise.
pub fn attachment_at(content: &Content, index: Option<usize>) -> Option<Attachment<'_>> {
    attachments(content)
        .into_iter()
        .find(|attachment| attachment.index == index)
}

/// A file name as the sender gave it, without any folder it named.
pub fn base_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// What agents are told about one attachment. `transcript` is a cached
/// transcript of a voice note or audio, when there is one.
pub fn describe(message: &Message, attachment: &Attachment, transcript: Option<&str>) -> Value {
    let media = attachment.media;
    let mut value = json!({
        "kind": attachment.kind.name(),
        "mime_type": media.mime,
        "downloaded": attachment.file().is_some(),
        "ref": reference(message, attachment.index),
    });
    if media.size > 0 {
        value["size_bytes"] = json!(media.size);
    }
    if let (Some(width), Some(height)) = (media.width, media.height) {
        value["width"] = json!(width);
        value["height"] = json!(height);
    }
    if let Some(seconds) = attachment.seconds {
        value["duration_seconds"] = json!(seconds);
    }
    if let Some(name) = attachment.file_name {
        value["file_name"] = json!(base_name(name));
    }
    if let Some(pages) = attachment.pages {
        value["pages"] = json!(pages);
    }
    if let Some(caption) = attachment.caption {
        value["caption"] = json!(caption);
    }
    if attachment.animated {
        value["animated"] = json!(true);
    }
    if attachment.kind.is_audio()
        && let Some(text) = transcript
    {
        value["transcript"] = json!(text);
    }
    value
}

/// The arguments `get_attachment` takes for this attachment, chat aside.
pub fn reference(message: &Message, index: Option<usize>) -> Value {
    let mut value = json!({ "message_id": message.id });
    if let Some(index) = index {
        value["index"] = json!(index);
    }
    value
}

/// Every attachment of `message`, described, with cached transcripts from
/// `transcript`.
pub fn describe_all(
    message: &Message,
    transcript: impl Fn(&Message) -> Option<String>,
) -> Vec<Value> {
    let attachments = attachments(&message.content);
    if attachments.is_empty() {
        return Vec::new();
    }
    let text = attachments
        .iter()
        .any(|attachment| attachment.kind.is_audio())
        .then(|| transcript(message))
        .flatten();
    attachments
        .iter()
        .map(|attachment| describe(message, attachment, text.as_deref()))
        .collect()
}
