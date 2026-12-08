use super::{Actor, Message};
use crate::{
    Error, Result, recordings,
    storage::source_maintenance::{
        DEFAULT_VALIDATION_BYTES, DEFAULT_VALIDATION_MS, ValidationRequest, ValidationSuccess,
    },
};

impl Actor {
    pub(super) fn start_source_validation(
        &mut self,
        id: &str,
        revision_id: &str,
        max_bytes: Option<u64>,
        max_ms: Option<u64>,
        decode_check: bool,
    ) -> Result<()> {
        let request = ValidationRequest {
            id: id.to_owned(),
            source_revision: revision_id.to_owned(),
            max_bytes: max_bytes.unwrap_or(DEFAULT_VALIDATION_BYTES),
            max_ms: max_ms.unwrap_or(DEFAULT_VALIDATION_MS),
            decode_check,
        };
        if !self.library.store_mut().begin_source_validation(&request)? {
            return Ok(());
        }
        let source = self
            .library
            .store()
            .source(revision_id)?
            .ok_or(Error::NotFound)?
            .source;
        let decoder = if decode_check {
            let Some(path) = self.library.store().dvr_status()?.decoder else {
                let error =
                    Error::InvalidInput("configure a decoder before running a decode validation");
                let _ = self
                    .library
                    .store_mut()
                    .fail_source_validation(id, &error.to_string());
                return Err(error);
            };
            Some(path)
        } else {
            None
        };
        let library_dir = self.library.directory().to_owned();
        let acquirer = self.acquirer.clone();
        let request_id = id.to_owned();
        let max_bytes = request.max_bytes;
        let max_ms = request.max_ms;
        self.validation_worker = Some(self.spawn_worker(
            move |stop| async move {
                let spec = recordings::SourceValidationSpec {
                    library_dir: &library_dir,
                    source: &source,
                    decoder_executable: decoder.as_deref(),
                    max_bytes,
                    max_ms,
                    decode_check,
                };
                recordings::validate_source(&acquirer, &spec, stop).await
            },
            move |result| Message::ValidationFinished {
                id: request_id,
                result,
            },
        )?);
        Ok(())
    }

    pub(super) fn finish_source_validation(
        &mut self,
        id: &str,
        result: Result<ValidationSuccess>,
    ) -> Result<()> {
        self.validation_worker.take();
        let outcome = match result {
            Ok(success) => self
                .library
                .store_mut()
                .finish_source_validation(id, &success),
            Err(error) => self
                .library
                .store_mut()
                .fail_source_validation(id, &error.to_string()),
        };
        let _ = self.schedule();
        outcome
    }
}
