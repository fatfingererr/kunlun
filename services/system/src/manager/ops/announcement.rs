//! `announcement.list` (any user): the system announcements kunlun-system holds, newest first,
//! read only. They are created and ended only on kunlun-system's host (`kunlun-system announce`);
//! the manager-app shows them and their history.
//!
//! | Case | Answer |
//! |---|---|
//! | `[announcements]` disabled | E4004 `not_available` |
//! | the journal cannot be used | E9204 `journal` |
//! | otherwise | [`kunlun_common::manager::ops::AnnouncementPage`] |

use kunlun_common::manager::ops::AnnouncementList;
use kunlun_common::manager::ManagerError;

use super::{not_available, read, Principal};
use crate::manager::ManagerContext;
use crate::store::Done;

/// `announcement.list`.
pub fn list(ctx: &ManagerContext, _p: &Principal, x: &AnnouncementList) -> Result<Done, ManagerError> {
    let Some(a) = &ctx.announcements else {
        return Err(not_available("announcement.list"));
    };
    read(a.page(x)?)
}
