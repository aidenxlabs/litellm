//! The vector store API of the call pipeline (design §8.18.7) over the parent module's rig: a
//! store is made only through a model the caller may use, and the file calls of a store answer
//! through the API as the use cases answer them.

use std::sync::Arc;

use litellm_app::error::AppError;
use litellm_app::resources::misc::ListQuery;
use litellm_app::resources::vector_store_api::VectorStoreResources;
use litellm_app::resources::vector_stores::{
    VectorStoreFilesEndpoint, VectorStores, VectorStoresEndpoint,
};
use serde_json::Value;

use super::super::MODEL;
use super::{create_req, update_file_req, vs_world};
use crate::support::bounded;

#[tokio::test]
async fn a_store_is_made_through_a_model_the_caller_may_use_and_its_files_are_served_by_the_api() {
    bounded(async {
        let v = vs_world("vs_api_create_and_files", 2, true).await;
        let owner = v.w.owner().await;
        let resources = VectorStoreResources::with_stores(
            Arc::clone(&v.w.rig.svc),
            VectorStores::new(
                Arc::clone(&v.w.rig.svc.resources),
                Arc::new(VectorStoresEndpoint::new(Arc::clone(&v.upstream))),
                Arc::new(VectorStoreFilesEndpoint::new(Arc::clone(&v.upstream))),
                Arc::clone(&v.upstream),
                None,
            ),
        );
        let unknown = resources
            .create(&owner, "no-such-model", create_req("docs", &[]))
            .await;
        assert!(
            matches!(unknown, Err(AppError::ModelNotFound)),
            "{:?}",
            unknown.map(|read| read.body)
        );
        let created = resources
            .create(&owner, MODEL, create_req("docs", &[]))
            .await
            .unwrap();
        let made = created.body["id"].as_str().unwrap_or_default().to_owned();
        assert_eq!(v.vs.get(&owner, &made).await.unwrap().id, made);

        let file = v.file(&owner, "a").await;
        let store = v.store(&owner, &[&file]).await;
        let query = ListQuery {
            after: None,
            limit: Some(10),
        };
        let listed = resources
            .list_files(&owner, &store.id, &query)
            .await
            .unwrap();
        let ids: Vec<&str> = listed.body["data"]
            .as_array()
            .map(|files| files.iter().filter_map(|f| f["id"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(ids, vec![file.as_str()]);
        let read = resources.get_file(&owner, &store.id, &file).await.unwrap();
        assert_eq!(read.body["id"], Value::from(file.as_str()));
        let updated = resources
            .update_file(&owner, &store.id, &file, update_file_req())
            .await
            .unwrap();
        assert_eq!(updated.body["id"], Value::from(file.as_str()));
        let content = resources
            .file_content(&owner, &store.id, &file)
            .await
            .unwrap();
        assert_eq!(content.body["file_id"], Value::from(file.as_str()));
        let removed = resources
            .delete_file(&owner, &store.id, &file)
            .await
            .unwrap();
        assert_eq!(removed.body["deleted"], Value::Bool(true));
        let gone = resources.get_file(&owner, &store.id, &file).await;
        assert!(
            matches!(gone, Err(AppError::NotFound)),
            "{:?}",
            gone.map(|read| read.body)
        );
        v.close().await;
    })
    .await;
}
