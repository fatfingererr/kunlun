//! `directory.status` and `directory.history` (any user), `directory.publish` (admin).
//!
//! `directory.publish` makes a full `manual` publication at once: every account as it is now,
//! stored through kunlun-data, then pushed. It answers E4104 when the shrink guard wants a
//! confirmation (`confirm_shrink`), E6100 while the store cannot write. Without
//! `[directory] enabled` the three operations answer E4004 `not_available`.

use kunlun_common::directory::PublishReason;
use kunlun_common::manager::ops::{DirectoryPublish, HistoryList};
use kunlun_common::manager::ManagerError;

use super::{invalid, not_available, read, Principal};
use crate::directory::Directory;
use crate::manager::ManagerContext;
use crate::store::Done;

fn directory<'a>(ctx: &'a ManagerContext, op: &str) -> Result<&'a Directory, ManagerError> {
    ctx.directory.as_ref().ok_or_else(|| not_available(op))
}

/// `directory.status`: the newest publication, the changes waiting, the next publish time, and
/// the consumers' acknowledgments.
pub fn status(ctx: &ManagerContext, _p: &Principal) -> Result<Done, ManagerError> {
    read(directory(ctx, "directory.status")?.status())
}

/// `directory.publish`: a manual full publication.
pub async fn publish(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: DirectoryPublish,
) -> Result<Done, ManagerError> {
    p.require_admin("directory.publish")?;
    let dir = directory(ctx, "directory.publish")?;
    dir.publish(p.caller(), rid, PublishReason::Manual, x.confirm_shrink, x.reason)
        .await
}

/// `directory.history`: stored publications, newest first; the cursor is a generation.
pub async fn history(ctx: &ManagerContext, _p: &Principal, x: &HistoryList) -> Result<Done, ManagerError> {
    let dir = directory(ctx, "directory.history")?;
    let cursor = match x.paging.cursor.as_deref() {
        Some(c) => Some(
            c.parse::<u64>()
                .map_err(|_| invalid("cursor", format!("cursor {c:?} is not a generation")))?,
        ),
        None => None,
    };
    read(dir.history(cursor, x.paging.effective_limit()).await?)
}
