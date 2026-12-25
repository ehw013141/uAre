#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamPiece {
    Thinking,
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Outside,
    Inside,
}

const OPEN_TAG: &str = "<think>";
const CLOSE_TAG: &str = "</think>";

pub struct StreamSanitizer {
    mode: Mode,
    pending: String,
}

impl Default for StreamSanitizer {
    fn default() -> Self {
        Self::new()
    }
}

fn hold_suffix(input: &str, tag: &str) -> usize {
    let max = tag.len().saturating_sub(1).min(input.len());
    for len in (1..=max).rev() {
        let start = input.len() - len;
        if input.is_char_boundary(start) && tag.starts_with(&input[start..]) {
            return len;
        }
    }
    0
}

impl StreamSanitizer {
    pub fn new() -> Self {
        Self {
            mode: Mode::Outside,
            pending: String::new(),
        }
    }

    pub fn is_inside(&self) -> bool {
        self.mode == Mode::Inside
    }

    pub fn push_reasoning(&mut self, chunk: &str) -> Vec<StreamPiece> {
        if chunk.is_empty() {
            Vec::new()
        } else {
            vec![StreamPiece::Thinking]
        }
    }

    pub fn push_content(&mut self, chunk: &str) -> Vec<StreamPiece> {
        if chunk.is_empty() {
            return Vec::new();
        }
        self.pending.push_str(chunk);
        let mut out = Vec::new();
        loop {
            match self.mode {
                Mode::Outside => {
                    if let Some(idx) = self.pending.find(OPEN_TAG) {
                        if idx > 0 {
                            out.push(StreamPiece::Text(self.pending[..idx].to_string()));
                        }
                        let cut = idx + OPEN_TAG.len();
                        self.pending.drain(..cut);
                        self.mode = Mode::Inside;
                        out.push(StreamPiece::Thinking);
                    } else {
                        let hold = hold_suffix(&self.pending, OPEN_TAG);
                        let emit_len = self.pending.len() - hold;
                        if emit_len > 0 {
                            let text = self.pending[..emit_len].to_string();
                            self.pending.drain(..emit_len);
                            out.push(StreamPiece::Text(text));
                        }
                        break;
                    }
                }
                Mode::Inside => {
                    if let Some(idx) = self.pending.find(CLOSE_TAG) {
                        let cut = idx + CLOSE_TAG.len();
                        self.pending.drain(..cut);
                        self.mode = Mode::Outside;
                    } else {
                        let hold = hold_suffix(&self.pending, CLOSE_TAG);
                        let drop_len = self.pending.len() - hold;
                        self.pending.drain(..drop_len);
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<StreamPiece> {
        let mut out = Vec::new();
        if self.mode == Mode::Outside && !self.pending.is_empty() {
            out.push(StreamPiece::Text(std::mem::take(&mut self.pending)));
        }
        self.pending.clear();
        out
    }

    pub fn abort(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(pieces: Vec<StreamPiece>) -> String {
        pieces
            .into_iter()
            .filter_map(|p| match p {
                StreamPiece::Text(t) => Some(t),
                StreamPiece::Thinking => None,
            })
            .collect()
    }

    #[test]
    fn strips_think_tags_split_across_arbitrary_chunks() {
        let mut s = StreamSanitizer::new();
        let mut out = Vec::new();
        for chunk in ["<", "th", "ink", ">秘密", "推理</thi", "nk>", "你", "好"] {
            out.extend(s.push_content(chunk));
        }
        out.extend(s.finish());
        assert_eq!(text_of(out.clone()), "你好");
        assert!(out.contains(&StreamPiece::Thinking));
    }

    #[test]
    fn drops_reasoning_content_entirely() {
        let mut s = StreamSanitizer::new();
        let pieces = s.push_reasoning("内心独白");
        assert_eq!(pieces, vec![StreamPiece::Thinking]);
        assert!(text_of(s.finish()).is_empty());
    }

    #[test]
    fn handles_unclosed_think_without_leaking_or_leftover_tags() {
        let mut s = StreamSanitizer::new();
        let mut out = s.push_content("开头<think>没有闭合的推理");
        out.extend(s.finish());
        assert_eq!(text_of(out), "开头");
        assert!(s.is_inside());
    }

    #[test]
    fn flushes_unmatched_angle_brackets_as_normal_text() {
        let mut s = StreamSanitizer::new();
        let mut out = Vec::new();
        for chunk in ["a < b", " <th", "x", " <THINK>大写不处理"] {
            out.extend(s.push_content(chunk));
        }
        out.extend(s.finish());
        assert_eq!(text_of(out), "a < b <thx <THINK>大写不处理");
    }

    #[test]
    fn abort_drops_pending_partial_tag() {
        let mut s = StreamSanitizer::new();
        let out = s.push_content("正文<thi");
        assert_eq!(text_of(out), "正文");
        s.abort();
        assert!(text_of(s.finish()).is_empty());
    }
}
