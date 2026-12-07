//! Ports `server-agents/shell/src/output.ts` (TypeScript reference).

use std::collections::VecDeque;

use garcon_contract::chat_types::{
    CommandOutputChannel, CommandOutputFormat, CommandOutputMessage,
};
use garcon_js::utf16;

pub const COMMAND_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub struct CommandOutputTail {
    chunks: VecDeque<CommandOutputMessage>,
    bytes: usize,
    pub truncated: bool,
}

impl CommandOutputTail {
    pub fn append(&mut self, message: CommandOutputMessage) {
        self.bytes += message.content.len();
        self.chunks.push_back(message);
        while self.bytes > COMMAND_OUTPUT_BYTES {
            self.truncated = true;
            let excess = self.bytes - COMMAND_OUTPUT_BYTES;
            // INFALLIBLE: a nonempty tail has a first chunk.
            let first = self
                .chunks
                .front_mut()
                .expect("tail accounts for at least one chunk");
            if first.content.len() <= excess {
                self.bytes -= first.content.len();
                self.chunks.pop_front();
            } else {
                let mut start = excess;
                while !first.content.is_char_boundary(start) {
                    start += 1;
                }
                first.offset += utf16::len(&first.content[..start]) as u64;
                first.content.replace_range(..start, "");
                self.bytes -= start;
            }
        }
    }

    pub fn messages(&self) -> Vec<CommandOutputMessage> {
        [CommandOutputChannel::Stdout, CommandOutputChannel::Stderr]
            .into_iter()
            .filter_map(|channel| {
                let mut chunks = self
                    .chunks
                    .iter()
                    .filter(|message| message.channel == channel);
                let mut first = chunks.next()?.clone();
                if self.truncated {
                    first.format = CommandOutputFormat::Plain;
                }
                for chunk in chunks {
                    first.content.push_str(&chunk.content);
                }
                Some(first)
            })
            .collect()
    }
}
