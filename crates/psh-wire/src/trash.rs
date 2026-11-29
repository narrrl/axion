//! `drive/*` for the trash. The batch requests reuse
//! [`LinkIdsRequest`](crate::drive::LinkIdsRequest) and answer
//! [`LinkResponses`](crate::drive::LinkResponses).

use serde::{Deserialize, Serialize};

/// `GET volumes/{id}/trash?PageSize=&Page=`; SDK
/// `enumerate_trash_node_uids`. Pages are 0-based.
#[derive(Debug, Default, Deserialize)]
pub struct TrashQuery {
    #[serde(rename = "PageSize", default)]
    pub page_size: Option<usize>,
    #[serde(rename = "Page", default)]
    pub page: Option<usize>,
}

/// SDK `VolumeTrashResponse`, upstream `ListVolumeTrashResponseDto`.
#[derive(Debug, Serialize)]
pub struct TrashResponse {
    #[serde(rename = "Trash")]
    pub trash: Vec<ShareTrash>,
}

/// SDK `ShareTrashDto`: one share's trashed links and, position by
/// position, their parents.
#[derive(Debug, Serialize)]
pub struct ShareTrash {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "LinkIDs")]
    pub link_ids: Vec<String>,
    #[serde(rename = "ParentIDs")]
    pub parent_ids: Vec<Option<String>>,
}
