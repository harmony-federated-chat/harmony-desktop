// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! One paste: tries what the clipboard offers, one type after the other, until one gives
//! something.

use wayland_client::protocol::wl_data_offer::WlDataOffer;

use crate::drag::{LIST_MAX, Progress, Reading};
use crate::offer::{self, Kind, Step};
use crate::{Dropped, Max, Pasted};

pub struct Request {
    pub max: Max,
    pub reply: Box<dyn FnOnce(Pasted) + Send>,
}

pub struct Paste {
    request: Request,
    /// The one being read, and those after it.
    step: Step,
    reading: Reading,
    rest: Vec<Step>,
}

impl Paste {
    /// Asks for the first of `steps`. `None` when there is nothing to wait for; the reply is
    /// given then.
    pub fn start(request: Request, steps: Vec<Step>, offer: Option<&WlDataOffer>) -> Option<Self> {
        let mut rest = steps.into_iter();
        let (Some(step), Some(offer)) = (rest.next(), offer) else {
            (request.reply)(Pasted::Other);
            return None;
        };
        let (mime, max) = match step {
            Step::Files(kind) => (kind.mime(), LIST_MAX),
            Step::Text(mime) => (mime, request.max.text),
            Step::Picture { mime, .. } => (mime, request.max.picture),
        };
        let Some(reading) = Reading::start(offer, mime, max) else {
            (request.reply)(Pasted::Failed);
            return None;
        };
        Some(Self {
            request,
            step,
            reading,
            rest: rest.collect(),
        })
    }

    pub fn reading(&self) -> &Reading {
        &self.reading
    }

    pub fn fail(self) {
        (self.request.reply)(Pasted::Failed);
    }

    /// Takes in what the other program wrote; gives itself back while there is more to come.
    pub fn read(mut self, offer: Option<&WlDataOffer>) -> Option<Self> {
        let data = match self.reading.read() {
            Progress::More => return Some(self),
            Progress::Done(data) => data,
            Progress::TooLarge => {
                (self.request.reply)(match self.step {
                    Step::Text(_) => Pasted::LongText,
                    Step::Files(_) | Step::Picture { .. } => Pasted::TooLarge,
                });
                return None;
            }
            Progress::Failed => {
                self.fail();
                return None;
            }
        };
        match found(self.step, data) {
            Some(found) => {
                (self.request.reply)(found);
                None
            }
            None => Self::start(self.request, self.rest, offer),
        }
    }
}

/// What the data of a step is, if it is anything.
fn found(step: Step, data: Vec<u8>) -> Option<Pasted> {
    match step {
        Step::Files(Kind::UriList) => {
            let files = offer::files(&data);
            (!files.is_empty()).then_some(Pasted::Files(Dropped::Files(files)))
        }
        Step::Files(Kind::Portal) => {
            offer::key(&data).map(|key| Pasted::Files(Dropped::Portal(key)))
        }
        Step::Text(_) => offer::text(&data).map(Pasted::Text),
        // The program ended, or lost the clipboard, before it wrote anything.
        Step::Picture { .. } if data.is_empty() => Some(Pasted::Failed),
        Step::Picture { name, .. } => Some(Pasted::Picture { name, data }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_without_files_is_nothing_and_an_empty_picture_an_error() {
        let list = Step::Files(Kind::UriList);
        assert_eq!(found(list, b"https://x.org/a.png\r\n".to_vec()), None);
        assert_eq!(
            found(list, b"file:///a".to_vec()),
            Some(Pasted::Files(Dropped::Files(vec!["/a".into()])))
        );
        let picture = Step::Picture {
            mime: "image/png",
            name: "pasted-image.png",
        };
        assert_eq!(found(picture, vec![]), Some(Pasted::Failed));
        assert_eq!(
            found(picture, vec![1]),
            Some(Pasted::Picture {
                name: "pasted-image.png",
                data: vec![1]
            })
        );
    }

    #[test]
    fn text_is_pasted_and_an_empty_one_is_nothing() {
        let step = Step::Text("text/plain");
        let text = |t: &str| Some(Pasted::Text(t.into()));
        assert_eq!(found(step, "a\r\nblå\r".into()), text("a\nblå\n"));
        assert_eq!(found(step, b"bl\xe5".to_vec()), text("blå"));
        assert_eq!(found(step, vec![]), None);
    }

    #[test]
    fn the_key_of_a_transfer_may_end_with_a_nul() {
        let step = Step::Files(Kind::Portal);
        assert_eq!(
            found(step, b"abc\0".to_vec()),
            Some(Pasted::Files(Dropped::Portal("abc".into())))
        );
        assert_eq!(found(step, vec![0]), None);
    }
}
