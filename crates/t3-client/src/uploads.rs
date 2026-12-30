//! Inputs remain in the draft until dispatch is acknowledged. The upstream
//! server needs a thread ID and message ID before it stores even the first
//! attachment. Preserve both across the prepare and submit operations.
use crate::{Error, Project, Questions, ThreadSummary, projection::decode};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use globe_core::session::attachments::{self, AnswerAttachment, AnswerFile, MAX_FILES, Media};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use uuid::Uuid;

const MIB: usize = 1 << 20;
pub const IMAGE_LIMIT: usize = attachments::MAX_IMAGES;
pub const TOTAL_IMAGE_BYTES: usize = attachments::MAX_BYTES;

/// A prepared attachment. The client never reads a file path from an RPC.
#[derive(Clone)]
pub struct UploadImage {
    pub(crate) name: String,
    pub(crate) mime: &'static str,
    bytes: Arc<[u8]>,
}

impl UploadImage {
    pub fn file(name: &str, bytes: Vec<u8>) -> Result<Self, Error> {
        if !AnswerAttachment::valid_name(name) || !(1..=TOTAL_IMAGE_BYTES).contains(&bytes.len()) {
            return Err(Error::Image);
        }
        Ok(Self {
            name: name.to_owned(),
            mime: Media::File.mime(),
            bytes: bytes.into(),
        })
    }

    pub fn is_file(&self) -> bool {
        self.mime == Media::File.mime()
    }

    pub fn new(name: &str, bytes: Vec<u8>) -> Result<Self, Error> {
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else {
            return Err(Error::Image);
        };
        let name = name.trim();
        if bytes.len() > 10 * MIB
            || name.is_empty()
            || name.encode_utf16().count() > 255
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
        {
            return Err(Error::Image);
        }
        Ok(Self {
            name: name.to_owned(),
            mime,
            bytes: bytes.into(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn byte_count(&self) -> usize {
        self.bytes.len()
    }

    fn upload(&self) -> Value {
        let mut url = format!("data:{};base64,", self.mime);
        BASE64_STANDARD.encode_string(&self.bytes, &mut url);
        let kind = if self.is_file() { "file" } else { "image" };
        json!({"type":kind,"name":self.name,"mimeType":self.mime,"sizeBytes":self.bytes.len(),"dataUrl":url})
    }
}

#[derive(Clone, Deserialize, Serialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub id: String,
}

#[derive(Deserialize)]
struct Persisted {
    attachments: Vec<Attachment>,
}

pub(super) enum Target {
    Start(Arc<Project>),
    Continue(Arc<ThreadSummary>, Option<crate::SteeringTarget>),
    Answer {
        request: Arc<Questions>,
        questions: Vec<String>,
        scope: Uuid,
    },
}

pub(super) struct Upload {
    pub target: Target,
    payload: Value,
    expected: Vec<(String, &'static str, u64)>,
}

impl Upload {
    pub(super) fn thread_id(&self) -> &str {
        self.payload["threadId"].as_str().expect("validated upload")
    }

    pub fn prepare(
        target: Target,
        mut payload: Value,
        images: Vec<UploadImage>,
    ) -> Result<(Self, Value), Error> {
        if images.is_empty()
            || images.len() > MAX_FILES
            || images.iter().filter(|item| !item.is_file()).count() > IMAGE_LIMIT
            || images.iter().map(UploadImage::byte_count).sum::<usize>() > TOTAL_IMAGE_BYTES
        {
            return Err(Error::Image);
        }
        let message = match &target {
            Target::Start(_) => {
                payload["threadId"] = json!(Uuid::new_v4().to_string());
                &payload["initialMessage"]
            }
            Target::Continue(..) => &payload,
            Target::Answer { .. } => return Err(Error::InvalidCommand),
        };
        let expected = images
            .iter()
            .map(|img| (img.name.clone(), img.mime, img.byte_count() as u64))
            .collect();
        let mut request = json!({"threadId":payload["threadId"],"messageId":message["messageId"]});
        if request["messageId"].as_str().is_none() || request["threadId"].as_str().is_none() {
            return Err(Error::InvalidCommand);
        }
        request["attachments"] = Value::Array(images.iter().map(UploadImage::upload).collect());
        Ok((
            Self {
                target,
                payload,
                expected,
            },
            request,
        ))
    }

    pub(super) fn answer(
        request: Arc<Questions>,
        scope: Uuid,
        payload: Value,
        files: &[AnswerFile],
    ) -> Result<(Self, Value), Error> {
        if !AnswerFile::valid(files)
            || payload["requestId"] != request.request_id
            || !payload["threadId"].is_string()
            || !payload["commandId"].is_string()
        {
            return Err(Error::InvalidCommand);
        }
        let mut questions = Vec::with_capacity(files.len());
        let mut expected = Vec::with_capacity(files.len());
        let mut uploads = Vec::with_capacity(files.len());
        for file in files {
            let info = &file.info;
            let field = request
                .questions
                .get(info.question)
                .filter(|q| q.custom())
                .ok_or(Error::InvalidCommand)?;
            let mime = info.media.mime();
            let mut url = format!("data:{mime};base64,");
            BASE64_STANDARD.encode_string(&file.data, &mut url);
            uploads.push(json!({
                "type":info.media.kind(), "name":info.name, "mimeType":mime,
                "sizeBytes":info.size_bytes, "questionId":field.id, "dataUrl":url
            }));
            questions.push(field.id.clone());
            expected.push((info.name.clone(), mime, info.size_bytes as u64));
        }
        let mut body = json!({"threadId":payload["threadId"],"messageId":payload["commandId"],"requestId":request.request_id});
        body["attachments"] = Value::Array(uploads);
        Ok((
            Self {
                target: Target::Answer {
                    request,
                    questions,
                    scope,
                },
                expected,
                payload,
            },
            body,
        ))
    }

    pub fn finish(mut self, value: Value) -> Result<Value, Error> {
        let native = matches!(self.target, Target::Answer { .. })
            || self
                .expected
                .iter()
                .any(|(_, mime, _)| *mime == Media::File.mime());
        if native
            && !value["attachments"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|item| item.as_object().is_some_and(|fields| fields.len() == 5))
            })
        {
            return Err(Error::Protocol);
        }
        let Persisted { attachments } = decode(value)?;
        let mut ids = HashSet::new();
        if attachments.len() != self.expected.len()
            || attachments
                .iter()
                .zip(&self.expected)
                .any(|(a, (name, mime, len))| {
                    a.kind
                        != (if *mime == Media::File.mime() {
                            "file"
                        } else {
                            "image"
                        })
                        || (native && !attachments::valid_id(&a.id))
                        || a.name != *name
                        || a.mime_type != *mime
                        || a.size_bytes != *len
                        || a.id.is_empty()
                        || a.id.len() > 128
                        || !a
                            .id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                        || !ids.insert(&a.id)
                })
        {
            return Err(Error::Protocol);
        }
        let message = match self.target {
            Target::Start(_) => &mut self.payload["initialMessage"],
            Target::Continue(..) => &mut self.payload,
            Target::Answer { questions, .. } => {
                let mut groups = std::collections::BTreeMap::<String, Vec<Attachment>>::new();
                for (question, receipt) in questions.into_iter().zip(attachments) {
                    groups.entry(question).or_default().push(receipt);
                }
                self.payload["attachmentsByQuestionId"] = json!(groups);
                return Ok(self.payload);
            }
        };
        message["attachments"] = json!(attachments);
        Ok(self.payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Questions;
    use globe_core::session::attachments::{AnswerFile, Media};

    #[test]
    fn an_answer_upload_preserves_its_questions_and_checks_every_receipt() {
        let form: Questions = serde_json::from_value(json!({"requestId":"r","questions":[
            {"id":"source","header":"Source","question":"Which?","options":[]},
            {"id":"notes","header":"Notes","question":"What?","options":[]}
        ]}))
        .unwrap();
        let form = Arc::new(form);
        let payload = json!({"commandId":"c","threadId":"t","requestId":"r","answers":{"source":"A","notes":""}});
        let files = vec![
            AnswerFile::new(1, "notes.txt".into(), Media::File, b"text".to_vec()).unwrap(),
            AnswerFile::new(0, "sample.jpg".into(), Media::Jpeg, vec![255, 216, 255, 1]).unwrap(),
            AnswerFile::new(1, "data.csv".into(), Media::File, b"1,2".to_vec()).unwrap(),
        ];
        let prepare =
            || Upload::answer(form.clone(), Uuid::new_v4(), payload.clone(), &files).unwrap();
        let (upload, request) = prepare();
        assert_eq!(request["messageId"], "c");
        assert_eq!(request["requestId"], "r");
        assert_eq!(request["attachments"][0]["questionId"], "notes");
        assert_eq!(request["attachments"][1]["questionId"], "source");
        let mut reply = json!({"attachments":request["attachments"]});
        for item in reply["attachments"].as_array_mut().unwrap() {
            let fields = item.as_object_mut().unwrap();
            fields.remove("questionId");
            fields.remove("dataUrl");
            item["id"] = json!(Uuid::new_v4().to_string());
        }
        let body = upload.finish(reply.clone()).unwrap();
        assert_eq!(body["answers"], payload["answers"]);
        assert_eq!(
            body["attachmentsByQuestionId"]["source"],
            json!([reply["attachments"][1]])
        );
        assert_eq!(
            body["attachmentsByQuestionId"]["notes"],
            json!([reply["attachments"][0], reply["attachments"][2]])
        );
        assert!(!body.to_string().contains("dataUrl"));
        for (key, value) in [
            ("path", json!("/bad")),
            ("type", json!("image")),
            ("name", json!("renamed")),
            ("id", reply["attachments"][1]["id"].clone()),
            ("id", json!("untrusted")),
        ] {
            let mut bad = reply.clone();
            bad["attachments"][0][key] = value;
            assert!(prepare().0.finish(bad).is_err());
        }
    }
}
