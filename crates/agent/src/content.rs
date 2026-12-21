//! What a thread's messages and tool calls hold, independent of the ACP SDK's types, so that a
//! frontend renders threads without depending on the protocol crate.

use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::v1::schema as acp;
use base64::Engine as _;

/// A photo or other file the user mentions in a message, sent to the agent as an ACP resource
/// link with a `file://` URI so its MCP tools can use the path directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub name: String,
    pub path: PathBuf,
}

impl Mention {
    /// The `file://` URI for this mention's path.
    pub fn uri(&self) -> String {
        file_uri(&self.path.to_string_lossy())
    }
}

/// One piece of a message or of a tool call's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Markdown text.
    Text(String),
    /// An image, decoded from the protocol's base64 (for example a preview the agent rendered).
    Image(Image),
    /// A link to a file or another resource the agent refers to.
    Link { uri: String, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime_type: String,
    pub data: Arc<[u8]>,
}

impl Content {
    /// The content of an ACP block. Audio, and images whose data is not valid base64, are left
    /// out: a thread has no way to show them.
    pub(crate) fn from_block(block: acp::ContentBlock) -> Option<Self> {
        match block {
            acp::ContentBlock::Text(text) => Some(Self::Text(text.text)),
            acp::ContentBlock::Image(image) => {
                let data = base64::engine::general_purpose::STANDARD
                    .decode(image.data.as_bytes())
                    .ok()?;
                Some(Self::Image(Image {
                    mime_type: image.mime_type,
                    data: data.into(),
                }))
            }
            acp::ContentBlock::ResourceLink(link) => Some(Self::Link {
                name: link.title.unwrap_or(link.name),
                uri: link.uri,
            }),
            acp::ContentBlock::Resource(resource) => match resource.resource {
                acp::EmbeddedResourceResource::TextResourceContents(text) => {
                    Some(Self::Text(text.text))
                }
                acp::EmbeddedResourceResource::BlobResourceContents(blob) => Some(Self::Link {
                    name: blob.uri.clone(),
                    uri: blob.uri,
                }),
                _ => None,
            },
            _ => None,
        }
    }

    /// The content of a tool call's output. Diffs become links to the changed file; terminals
    /// and sub-sessions are left out (Rohditor offers agents neither).
    pub(crate) fn from_tool_call_content(content: acp::ToolCallContent) -> Option<Self> {
        match content {
            acp::ToolCallContent::Content(content) => Self::from_block(content.content),
            acp::ToolCallContent::Diff(diff) => {
                let path = diff.path.display().to_string();
                Some(Self::Link {
                    uri: file_uri(&path),
                    name: path,
                })
            }
            _ => None,
        }
    }
}

/// A `file://` URI for `path`, percent-encoding every byte but the unreserved characters,
/// `/` and `:` (so spaces, `#` and `?` stay part of the path).
fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_images_and_drops_invalid_base64() {
        let image = acp::ContentBlock::Image(acp::ImageContent::new("AQID", "image/jpeg"));
        assert_eq!(
            Content::from_block(image),
            Some(Content::Image(Image {
                mime_type: "image/jpeg".into(),
                data: Arc::from([1_u8, 2, 3].as_slice()),
            }))
        );
        let broken = acp::ContentBlock::Image(acp::ImageContent::new("not base64!", "image/png"));
        assert_eq!(Content::from_block(broken), None);
    }

    #[test]
    fn diff_links_percent_encode_the_path() {
        let diff = acp::ToolCallContent::Diff(acp::Diff::new("/photos/my edit #2.xmp", "new"));
        assert_eq!(
            Content::from_tool_call_content(diff),
            Some(Content::Link {
                uri: "file:///photos/my%20edit%20%232.xmp".into(),
                name: "/photos/my edit #2.xmp".into(),
            })
        );
    }

    #[test]
    fn links_prefer_their_title() {
        let link = acp::ResourceLink::new("a.dng", "file:///photos/a.dng").title("Photo A");
        assert_eq!(
            Content::from_block(acp::ContentBlock::ResourceLink(link)),
            Some(Content::Link {
                uri: "file:///photos/a.dng".into(),
                name: "Photo A".into()
            })
        );
    }

    #[test]
    fn mention_uri_percent_encodes_the_path() {
        let mention = Mention {
            name: "my photo #1.ARW".into(),
            path: PathBuf::from("/photos/my photo #1.ARW"),
        };
        assert_eq!(mention.uri(), "file:///photos/my%20photo%20%231.ARW");
    }
}
