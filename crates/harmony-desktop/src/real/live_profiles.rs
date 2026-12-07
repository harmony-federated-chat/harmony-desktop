// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Profile pages and personas of the real backend (harmony-chat §2.11): verifying the personas
//! other people present, the profile page, presenting and re-issuing the user's own personas.
//! A child of `live`, so it reaches the cache.

use harmony_core::persona::{PersonaCert, PersonaId, PersonaProfile};
use iced::futures::future::join_all;

use super::{Live, lock};
use crate::backend::{BackendError, Community, ProfileScope, ProfileView, Result, User};
use crate::real::map::{self, PersonaShown, Personas};

fn secs() -> u64 {
    u64::try_from(crate::backend::now_ms() / 1000).unwrap_or(0)
}

fn fail<T>(why: impl Into<String>) -> Result<T> {
    Err(BackendError(why.into()))
}

/// Where a persona is presented.
pub enum Place<'a> {
    Community(&'a str),
    Dm(&'a str),
}

impl Place<'_> {
    fn scope(&self) -> String {
        match self {
            Self::Community(id) => format!("chat:{id}"),
            Self::Dm(id) => format!("dm:{id}"),
        }
    }
}

fn shown(pid: &PersonaId, profile: &PersonaProfile) -> PersonaShown {
    PersonaShown {
        pid: pid.to_string(),
        display_name: profile.display_name().map(str::to_owned),
        avatar: profile.avatar().map(str::to_owned),
    }
}

impl Live {
    /// The profile a certificate presents, if it verifies for `scope` (spec §2.11.4).
    async fn verified(&self, cert: &PersonaCert, scope: &str) -> Option<PersonaProfile> {
        self.client.verify_persona(cert, scope).await.ok()
    }

    /// The personas the members of a community present, verified.
    pub(in crate::real) async fn member_personas(
        &self,
        community: &str,
        members: &[harmony_client::chat::Member],
    ) -> Personas {
        let scope = format!("chat:{community}");
        let found = join_all(
            members
                .iter()
                .filter_map(|m| m.persona.as_ref().map(|c| (m.fid.clone(), c)))
                .map(|(fid, cert)| {
                    let scope = scope.clone();
                    async move {
                        let profile = self.verified(cert, &scope).await?;
                        Some((fid, shown(cert.statement().pid(), &profile)))
                    }
                }),
        )
        .await;
        found.into_iter().flatten().collect()
    }

    /// The personas the participants of a DM present, verified.
    pub(in crate::real) async fn dm_personas(
        &self,
        channel: &harmony_client::chat::Channel,
    ) -> Personas {
        let scope = format!("dm:{}", channel.id);
        let found = join_all(channel.personas.iter().map(|(fid, cert)| {
            let scope = scope.clone();
            async move {
                let profile = self.verified(cert, &scope).await?;
                Some((fid.clone(), shown(cert.statement().pid(), &profile)))
            }
        }))
        .await;
        found.into_iter().flatten().collect()
    }

    /// The profile page of `user` (spec §2.11.2).
    pub(in crate::real) async fn profile_view(
        &self,
        user: &str,
        scope: &ProfileScope,
    ) -> Result<ProfileView> {
        let fid: harmony_core::fid::Fid = match user.parse() {
            Ok(f) => f,
            Err(_) => return fail("That is not a valid address."),
        };
        let server = fid.host();
        // The root profile comes from the actor's own provider, wherever that is.
        let (root, mut note) = match self.client.get_profile(user).await {
            Ok(p) => (Some(p), None),
            Err(e) => (
                None,
                Some(format!(
                    "{server} could not be asked for the full profile ({e}); this is what is known."
                )),
            ),
        };
        let mut shown_user: User = lock(&self.cache).people.user(user);
        let mut created = None;
        let mut banner = None;
        let mut bio = None;
        if let Some(p) = &root {
            if let Some(n) = p.display_name.clone().filter(|n| !n.trim().is_empty()) {
                shown_user.name = n;
            }
            shown_user.avatar.clone_from(&p.avatar);
            shown_user.bot = p.bot;
            banner.clone_from(&p.banner);
            bio.clone_from(&p.bio);
            created = p.created_at.and_then(|c| i64::try_from(c).ok());
        }
        let mut roles = Vec::new();
        let mut joined = None;
        let mut nick: Option<String> = None;
        let mut persona: Option<(PersonaId, PersonaProfile)> = None;
        if let Some(community) = &scope.community {
            if let Ok(m) = self.client.get_member(&community.0, user).await {
                nick = m
                    .nick
                    .clone()
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty());
                joined = Some(map::millis(m.joined_at));
                if let Some(view) = self.view(&community.0) {
                    roles = view
                        .roles
                        .iter()
                        .filter(|r| m.roles.contains(&r.id))
                        .map(map::role)
                        .collect();
                    roles.sort_by_key(|r| std::cmp::Reverse(r.rank));
                }
                if let Some(cert) = &m.persona
                    && let Some(profile) =
                        self.verified(cert, &format!("chat:{}", community.0)).await
                {
                    persona = Some((cert.statement().pid().clone(), profile));
                }
            }
        } else if let Some(dm) = &scope.dm {
            let channel = lock(&self.cache).dms.iter().find(|d| d.id == dm.0).cloned();
            if let Some(cert) = channel.as_ref().and_then(|c| c.personas.get(user))
                && let Some(profile) = self.verified(cert, &format!("dm:{}", dm.0)).await
            {
                persona = Some((cert.statement().pid().clone(), profile));
            }
        }
        // Where a persona is presented its profile is the page: nothing of the root's but the
        // address (spec §2.11.3).
        if let Some((pid, profile)) = &persona {
            shown_user = map::as_persona(shown_user, Some(&shown(pid, profile)));
            banner = profile.banner().map(str::to_owned);
            bio = profile.bio().map(str::to_owned);
            created = None;
        }
        // A nickname wins in the community where it was given (spec §2.6).
        if let Some(n) = nick {
            shown_user.name = n;
        }
        let mutual = self.mutual_communities(user).await;
        if root.is_none() && persona.is_none() && mutual.is_empty() && joined.is_none() {
            note = note.or_else(|| Some("Nothing more is known about this person.".to_owned()));
        }
        Ok(ProfileView {
            user: shown_user,
            root: user.to_owned(),
            server,
            banner,
            bio,
            custom_status: None,
            mutual,
            roles,
            joined,
            created,
            note,
        })
    }

    /// The communities of the signed-in user that `fid` is in too: asked of each host, because
    /// the actor's home server does not know them (spec §2.11.2).
    async fn mutual_communities(&self, fid: &str) -> Vec<Community> {
        let mine = self.communities();
        if fid == self.saved.fid {
            return mine;
        }
        let checks = join_all(mine.iter().map(|c| async move {
            self.client
                .get_member(&c.id.0, fid)
                .await
                .is_ok()
                .then(|| c.clone())
        }))
        .await;
        checks.into_iter().flatten().collect()
    }

    /// A persona of the account, with the profile its certificates carry.
    async fn own_persona(&self, pid: &str) -> Result<(PersonaId, PersonaProfile)> {
        let list = super::super::RealBackend::personas_client(self)?
            .list()
            .await
            .map_err(|e| BackendError(e.to_string()))?;
        let found = list.into_iter().find(|p| p.pid == pid);
        let Some(persona) = found else {
            return fail("That persona does not exist any more.");
        };
        let pid = pid
            .parse::<PersonaId>()
            .map_err(|e| BackendError(e.to_string()))?;
        let profile = persona.profile().map_err(|e| BackendError(e.to_string()))?;
        Ok((pid, profile))
    }

    /// A certificate presenting `pid` with `profile` in `place`, signed with this session.
    fn sign_persona(
        &self,
        pid: &PersonaId,
        profile: PersonaProfile,
        place: &Place<'_>,
    ) -> Result<PersonaCert> {
        self.sign_for(pid, profile, &place.scope())
    }

    fn sign_for(
        &self,
        pid: &PersonaId,
        profile: PersonaProfile,
        scope: &str,
    ) -> Result<PersonaCert> {
        let fid = self
            .saved
            .fid
            .parse()
            .map_err(|_| BackendError("Your address is not valid.".into()))?;
        let session = self
            .saved
            .session_id
            .parse()
            .map_err(|_| BackendError("Your session is not valid.".into()))?;
        self.renewing
            .sign_persona(&fid, &session, pid, profile, scope)
            .map_err(|e| BackendError(e.to_string()))
    }

    /// Signs persona `pid`'s certificate for whatever place the SDK names, to put it in the
    /// request that joins or creates the place (spec §2.11.6).
    pub(in crate::real) async fn persona_signer(
        &self,
        pid: &str,
    ) -> Result<impl Fn(&str) -> std::result::Result<PersonaCert, String> + Send + Sync + '_> {
        let (pid, profile) = self.own_persona(pid).await?;
        Ok(move |scope: &str| self.sign_for(&pid, profile.clone(), scope).map_err(|e| e.0))
    }

    /// Presents persona `pid` in `place`, or the root identity (`None`).
    pub(in crate::real) async fn present(&self, place: Place<'_>, pid: Option<&str>) -> Result<()> {
        match (pid, &place) {
            (None, Place::Community(id)) => {
                call(self.client.clear_member_persona(id).await)?;
            }
            (None, Place::Dm(id)) => {
                call(self.client.clear_dm_persona(id).await)?;
            }
            (Some(pid), _) => {
                let (pid, profile) = self.own_persona(pid).await?;
                let cert = self.sign_persona(&pid, profile, &place)?;
                match place {
                    Place::Community(id) => {
                        call(self.client.set_member_persona(id, &cert).await)?;
                    }
                    Place::Dm(id) => {
                        call(self.client.set_dm_persona(id, &cert).await)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Gives every place that shows a persona a fresh certificate: the ones that are half spent
    /// (`only` is `None`, the periodic run), or all of `only` after its profile changed. A
    /// persona that does not exist any more is dropped from the places that still show it.
    pub(in crate::real) async fn reissue_personas(&self, only: Option<&str>) {
        self.reissue_or_drop_personas(only, false).await;
    }

    /// Takes the persona `pid` out of every community and DM that shows it: they show the
    /// account again. Used before the persona is deleted.
    pub(in crate::real) async fn drop_persona_everywhere(&self, pid: &str) {
        self.reissue_or_drop_personas(Some(pid), true).await;
    }

    async fn reissue_or_drop_personas(&self, only: Option<&str>, drop: bool) {
        let now = secs();
        let me = self.saved.fid.clone();
        let personas = match super::super::RealBackend::personas_client(self) {
            Ok(c) => c.list().await.unwrap_or_default(),
            Err(_) => return,
        };
        let wanted = |cert: &PersonaCert| match only {
            Some(p) => cert.statement().pid().as_str() == p,
            None => cert.statement().due_for_renewal(now),
        };
        let mut places: Vec<(String, bool, PersonaCert)> = Vec::new();
        for community in self.communities() {
            if let Ok(m) = self.client.get_member(&community.id.0, &me).await
                && let Some(cert) = m.persona
                && wanted(&cert)
            {
                places.push((community.id.0, false, cert));
            }
        }
        if let Ok(dms) = self.client.all_dms().await {
            for dm in dms {
                if let Some(cert) = dm.personas.get(&me).cloned()
                    && wanted(&cert)
                {
                    places.push((dm.id, true, cert));
                }
            }
        }
        for (id, dm, cert) in places {
            let place = if dm {
                Place::Dm(&id)
            } else {
                Place::Community(&id)
            };
            let pid = cert.statement().pid().to_string();
            // Dropping: as if the persona were already gone, so the place is cleared.
            let persona = personas.iter().find(|p| p.pid == pid && !drop);
            let result = match persona.and_then(|p| p.profile().ok()) {
                Some(profile) => match self.sign_persona(cert.statement().pid(), profile, &place) {
                    Ok(fresh) => match place {
                        Place::Community(id) => {
                            self.client.set_member_persona(id, &fresh).await.map(|_| ())
                        }
                        Place::Dm(id) => self.client.set_dm_persona(id, &fresh).await.map(|_| ()),
                    },
                    Err(_) => continue,
                },
                None => match place {
                    Place::Community(id) => self.client.clear_member_persona(id).await.map(|_| ()),
                    Place::Dm(id) => self.client.clear_dm_persona(id).await.map(|_| ()),
                },
            };
            if let Err(e) = result {
                eprintln!("harmony-desktop: could not renew the persona in {id}: {e}");
            }
        }
    }

    /// The image of an actor's avatar or banner, from the actor's own provider.
    pub(in crate::real) async fn actor_image(&self, fid: &str, id: &str) -> Result<Vec<u8>> {
        call(self.client.download_actor_image(fid, id).await)
    }

    /// The user's own bio and banner.
    pub(in crate::real) async fn my_profile(&self) -> Result<crate::backend::MyProfile> {
        let p = call(self.client.get_profile(&self.saved.fid).await)?;
        Ok(crate::backend::MyProfile {
            bio: p.bio,
            banner: p.banner,
        })
    }
}

use super::call;
