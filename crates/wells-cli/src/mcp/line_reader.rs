use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(String),
    Oversized,
}

pub struct LineReader<R> {
    reader: R,
    limit: usize,
    pending: Vec<u8>,
    oversized: bool,
}

impl<R: AsyncBufRead + Unpin> LineReader<R> {
    pub fn new(reader: R, limit: usize) -> Self {
        Self {
            reader,
            limit,
            pending: Vec::new(),
            oversized: false,
        }
    }

    pub async fn next(&mut self) -> io::Result<Option<Line>> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            if chunk.is_empty() {
                let unfinished = self.oversized || !self.pending.is_empty();
                return Ok(unfinished.then(|| self.take()));
            }
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let used = newline.unwrap_or(chunk.len());
            self.oversized |= self.pending.len() + used > self.limit;
            if self.oversized {
                self.pending.clear();
            } else {
                self.pending.extend_from_slice(&chunk[..used]);
            }
            self.reader.consume(newline.map_or(used, |at| at + 1));
            if newline.is_some() {
                return Ok(Some(self.take()));
            }
        }
    }

    fn take(&mut self) -> Line {
        let bytes = std::mem::take(&mut self.pending);
        if std::mem::take(&mut self.oversized) {
            return Line::Oversized;
        }
        Line::Text(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    async fn lines(input: &[u8], capacity: usize) -> Vec<Line> {
        let mut reader = LineReader::new(BufReader::with_capacity(capacity, input), 5);
        let mut found = Vec::new();
        while let Some(line) = reader.next().await.expect("read") {
            found.push(line);
        }
        found
    }

    #[tokio::test]
    async fn splits_lines_for_every_buffer_size() {
        for capacity in 1..12 {
            assert_eq!(
                lines("12345\n\né\n123456\nab".as_bytes(), capacity).await,
                [
                    Line::Text("12345".to_owned()),
                    Line::Text(String::new()),
                    Line::Text("é".to_owned()),
                    Line::Oversized,
                    Line::Text("ab".to_owned()),
                ]
            );
        }
    }

    #[tokio::test]
    async fn empty_input_has_no_lines() {
        assert!(lines(b"", 4).await.is_empty());
    }
}
