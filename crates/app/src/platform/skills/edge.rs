//! What the HTTP edge of skills calls: the service behind an object-safe trait. The per-IP throttle
//! of the unauthenticated discovery routes is [`crate::ops::edge::IpThrottle`].

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use litellm_domain::ids::SkillId;
use litellm_ports::blob::{BlobError, BlobStore};
use litellm_ports::clock::IdGen;
use litellm_ports::documents::ArchiveInspector;
use litellm_ports::platform::{SearchModelSource, Skill, SkillRepo};

use super::service::{SkillError, SkillListing, SkillService, SkillUpload};
use crate::auth::Principal;
use crate::router::smart::Embedder;

pub trait SkillEdge: Send + Sync {
    fn create<'a>(
        &'a self,
        caller: &'a Principal,
        upload: SkillUpload<'a>,
    ) -> BoxFuture<'a, Result<Skill, SkillError>>;

    fn get<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
    ) -> BoxFuture<'a, Result<Skill, SkillError>>;

    fn list<'a>(&'a self, caller: &'a Principal) -> BoxFuture<'a, Result<Vec<Skill>, SkillError>>;

    fn delete<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
    ) -> BoxFuture<'a, Result<(), SkillError>>;

    fn search<'a>(
        &'a self,
        caller: &'a Arc<Principal>,
        query: &'a str,
        top: usize,
    ) -> BoxFuture<'a, Result<Vec<SkillListing>, SkillError>>;

    fn archive<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Bytes, BlobError>>, SkillError>>;

    fn set_visibility<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
        public: bool,
    ) -> BoxFuture<'a, Result<(), SkillError>>;

    fn public_index<'a>(
        &'a self,
        org: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Vec<Skill>, SkillError>>;

    fn public_archive<'a>(
        &'a self,
        id: SkillId,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Bytes, BlobError>>, SkillError>>;
}

impl<R, B, I, E, M, G> SkillEdge for SkillService<R, B, I, E, M, G>
where
    R: SkillRepo + 'static,
    B: BlobStore + 'static,
    I: ArchiveInspector + 'static,
    E: Embedder + 'static,
    M: SearchModelSource + 'static,
    G: IdGen + 'static,
{
    fn create<'a>(
        &'a self,
        caller: &'a Principal,
        upload: SkillUpload<'a>,
    ) -> BoxFuture<'a, Result<Skill, SkillError>> {
        Box::pin(SkillService::create(self, caller, upload))
    }

    fn get<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
    ) -> BoxFuture<'a, Result<Skill, SkillError>> {
        Box::pin(SkillService::get(self, caller, id))
    }

    fn list<'a>(&'a self, caller: &'a Principal) -> BoxFuture<'a, Result<Vec<Skill>, SkillError>> {
        Box::pin(SkillService::list(self, caller))
    }

    fn delete<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
    ) -> BoxFuture<'a, Result<(), SkillError>> {
        Box::pin(SkillService::delete(self, caller, id))
    }

    fn search<'a>(
        &'a self,
        caller: &'a Arc<Principal>,
        query: &'a str,
        top: usize,
    ) -> BoxFuture<'a, Result<Vec<SkillListing>, SkillError>> {
        Box::pin(SkillService::search(self, caller, query, top))
    }

    fn archive<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Bytes, BlobError>>, SkillError>> {
        Box::pin(SkillService::archive(self, caller, id))
    }

    fn set_visibility<'a>(
        &'a self,
        caller: &'a Principal,
        id: SkillId,
        public: bool,
    ) -> BoxFuture<'a, Result<(), SkillError>> {
        Box::pin(SkillService::set_visibility(self, caller, id, public))
    }

    fn public_index<'a>(
        &'a self,
        org: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Vec<Skill>, SkillError>> {
        Box::pin(SkillService::public_index(self, org))
    }

    fn public_archive<'a>(
        &'a self,
        id: SkillId,
    ) -> BoxFuture<'a, Result<BoxStream<'a, Result<Bytes, BlobError>>, SkillError>> {
        Box::pin(SkillService::public_archive(self, id))
    }
}
