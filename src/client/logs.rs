//! LogManager methods on [`Client`](super::Client).

use crate::error::Error;
use crate::protocol::{ByteReader, ByteWriter, DeviceId, Header, PacketId};

use super::Client;

impl Client {
    /// Clear the server's log buffer.
    pub async fn clear_log_buffer(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::ClearLogBuffer, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Request the server's log buffer; entries arrive as
    /// [`Event::LoggedEntry`](crate::events::Event::LoggedEntry) messages.
    pub async fn get_log_buffer(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::GetLogBuffer, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Get the current log level.
    pub async fn get_log_level(&mut self) -> Result<u32, Error> {
        let payload = self
            .request(PacketId::GetLogLevel, DeviceId(0), &[])
            .await?;
        let mut r = ByteReader::new(&payload);
        Ok(r.read_u32()?)
    }

    /// Set the log level on the server.
    pub async fn set_log_level(&mut self, level: u32) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        w.write_u32(level);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetLogLevel, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }
}
