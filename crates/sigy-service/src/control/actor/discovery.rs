use super::{Actor, Message};
use crate::{
    Error, Result,
    discovery::{RefreshBatch, RefreshRequest, radio_browser},
};

impl Actor {
    pub(super) fn start_directory(&mut self, id: &str, request: RefreshRequest) -> Result<()> {
        self.start_directory_pages(id, request, 1)
    }

    pub(super) fn start_directory_pages(
        &mut self,
        id: &str,
        request: RefreshRequest,
        max_pages: u8,
    ) -> Result<()> {
        if !self.library.store_mut().begin_refresh(id, &request)? {
            return Ok(());
        }
        let id = id.to_owned();
        let acquirer = self.acquirer.clone();
        self.directory_worker = Some(self.spawn_worker(
            move |mut stop| async move {
                tokio::select! {
                    biased;
                    _ = stop.changed() => Err(Error::Acquisition("directory refresh stopped")),
                    result = radio_browser::refresh_pages(&acquirer, &request, max_pages) => result,
                }
            },
            move |result| Message::DirectoryFinished {
                id,
                max_pages,
                result,
            },
        )?);
        Ok(())
    }

    pub(super) fn finish_directory(
        &mut self,
        id: &str,
        max_pages: u8,
        result: Result<RefreshBatch>,
    ) -> Result<()> {
        self.directory_worker.take();
        match result.and_then(|batch| {
            self.library
                .store_mut()
                .finish_refresh_pages(id, batch, max_pages)
        }) {
            Ok(()) => Ok(()),
            Err(error) => self.library.store_mut().fail_refresh(id, &error),
        }
    }
}
