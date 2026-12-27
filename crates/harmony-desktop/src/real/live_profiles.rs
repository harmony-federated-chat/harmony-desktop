// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Profile pages and personas of the real backend (harmony-chat §2.11): verifying the personas
//! other people present, the profile page, presenting and re-issuing the user's own personas.
//! A child of `live`, so it reaches the cache.

use std::collections::HashMap;

use harmony_client::chat as sdk;
use harmony_client::chat::PersonaRejected;
use harmony_core::persona::{PersonaCert, PersonaId, PersonaProfile};
use iced::futures::future::join_all;

use super::{Live, lock};
use crate::backend::{
    BackendError, Community, Event, OwnProfile, ProfileScope, ProfileValues, ProfileView, Result,
    User, UserId,
};
use crate::own_profile::{DOUBT_NOTE, INVALID_NOTE, SIGNED_BEFORE_NOTE, UNCHECKED_NOTE, some};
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

/// What is shown of a certificate: the verified persona, or that there is an unchecked one.
#[derive(Debug, Clone)]
pub(super) struct Verified {
    pub shown: PersonaShown,
    pub bio: Option<String>,
    pub banner: Option<String>,
}

fn verified_as(pid: &PersonaId, profile: &PersonaProfile) -> Verified {
    Verified {
        shown: PersonaShown {
            pid: pid.to_string(),
            display_name: profile.display_name().map(str::to_owned),
            avatar: profile.avatar().map(str::to_owned),
        },
        bio: profile.bio().map(str::to_owned),
        banner: profile.banner().map(str::to_owned),
    }
}

/// What to show after a check (spec §2.11.4): only a certificate that is over shows the account
/// (`None`). While one cannot be checked, the persona verified before in that place stays.
fn presented(
    kept: &mut HashMap<(String, String), Verified>,
    key: (String, String),
    checked: std::result::Result<Verified, PersonaRejected>,
) -> Option<Verified> {
    match checked {
        Ok(v) => {
            kept.insert(key, v.clone());
            Some(v)
        }
        Err(PersonaRejected::Unknown) if kept.contains_key(&key) => kept.get(&key).cloned(),
        Err(why) => {
            kept.remove(&key);
            (!why.shows_account()).then(|| Verified {
                shown: PersonaShown::unchecked(),
                bio: None,
                banner: None,
            })
        }
    }
}

impl Live {
    /// What the certificate `fid` presents in `scope` shows; `None` for the account.
    async fn verified(&self, cert: &PersonaCert, scope: &str, fid: &str) -> Option<Verified> {
        let checked = self
            .client
            .verify_persona(cert, scope)
            .await
            .map(|profile| verified_as(cert.statement().pid(), &profile));
        let key = (scope.to_owned(), fid.to_owned());
        presented(&mut lock(&self.cache).personas, key, checked)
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
                        let v = self.verified(cert, &scope, &fid).await?;
                        Some((fid, v.shown))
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
                let v = self.verified(cert, &scope, fid).await?;
                Some((fid.clone(), v.shown))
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
            } else if p.state == sdk::ProfileState::Invalid {
                // Of an invalid profile only the address shows, also where a list had a name.
                map::local_part(user).clone_into(&mut shown_user.name);
                self.learn(p);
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
        let mut persona: Option<Verified> = None;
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
                if let Some(cert) = &m.persona {
                    let scope = format!("chat:{}", community.0);
                    persona = self.verified(cert, &scope, user).await;
                }
            }
        } else if let Some(dm) = &scope.dm {
            let channel = lock(&self.cache).dms.iter().find(|d| d.id == dm.0).cloned();
            if let Some(cert) = channel.as_ref().and_then(|c| c.personas.get(user)) {
                persona = self.verified(cert, &format!("dm:{}", dm.0), user).await;
            }
        }
        // Where a persona is presented its profile is the page: nothing of the root's but the
        // address (spec §2.11.3).
        if let Some(v) = &persona {
            shown_user = map::as_persona(shown_user, Some(&v.shown));
            banner.clone_from(&v.banner);
            bio.clone_from(&v.bio);
            created = None;
        }
        // Of the account's own profile, not of a persona. Where the user is asked about their
        // own values these show, whatever the state.
        let line = root
            .as_ref()
            .filter(|p| persona.is_none() && p.to_confirm.is_none())
            .and_then(|p| card_line(p.state, p.problem, p.outdated));
        if let Some(line) = line {
            note = Some(line.to_owned());
        }
        // The own page says what of it was seen; a nickname is not the profile's name.
        let mine = root
            .as_ref()
            .filter(|_| user == self.saved.fid && persona.is_none())
            .map(|p| {
                let fields = own_of(p).fields;
                ProfileValues {
                    name: fields.name.filter(|_| nick.is_none()),
                    ..fields
                }
            });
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
            mine,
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

    /// Keeps what `p` says of the person for the names and pictures shown from here on.
    fn learn(&self, p: &sdk::Profile) {
        let name = p.display_name.clone().unwrap_or_default();
        lock(&self.cache)
            .people
            .learned(&p.fid, name, p.avatar.clone());
    }

    fn keep_own(&self, p: &sdk::Profile) -> OwnProfile {
        self.learn(p);
        own_of(p)
    }

    /// What a changed profile changes on screen.
    pub(in crate::real) fn profile_changed(&self, p: sdk::Profile) -> Vec<Event> {
        self.learn(&p);
        let user = UserId::new(p.fid.clone());
        let mut events = vec![];
        let (name, avatar) = if p.fid == self.saved.fid {
            let own = own_of(&p);
            let shown = (
                own.display_name.clone(),
                some(own.fields.avatar.as_ref()).map(str::to_owned),
            );
            events.push(Event::OwnProfile(Box::new(own)));
            shown
        } else {
            let name = p.display_name.filter(|n| !n.trim().is_empty());
            let name = name.unwrap_or_else(|| map::local_part(&p.fid).to_owned());
            (name, p.avatar)
        };
        events.push(Event::NameChanged {
            user: user.clone(),
            name,
        });
        events.push(Event::AvatarChanged { user, avatar });
        events
    }

    pub(in crate::real) async fn own_profile(&self) -> Result<OwnProfile> {
        let p = call(self.client.get_profile(&self.saved.fid).await)?;
        Ok(self.keep_own(&p))
    }

    pub(in crate::real) async fn own_profile_shown(
        &self,
        shown: ProfileValues,
    ) -> Result<OwnProfile> {
        let own = call(self.client.own_profile_shown(&shown_of(shown)).await)?;
        Ok(self.keep_own(&own.profile))
    }

    pub(in crate::real) async fn save_profile(&self, values: ProfileValues) -> Result<OwnProfile> {
        let value = |v: Option<String>| v.map(|v| Some(v).filter(|v| !v.is_empty()));
        let edit = sdk::ProfileEdit {
            display_name: value(values.name),
            bio: value(values.bio),
            avatar: value(values.avatar),
            banner: value(values.banner),
        };
        let p = call(self.client.edit_profile(edit).await)?;
        Ok(self.keep_own(&p))
    }

    pub(in crate::real) async fn confirm_profile(
        &self,
        values: ProfileValues,
    ) -> Result<OwnProfile> {
        let p = call(self.client.confirm_profile(&shown_of(values)).await)?;
        Ok(self.keep_own(&p))
    }
}

/// The own profile as the app has it (harmony-chat §2.11.7).
pub(in crate::real) fn own_of(p: &sdk::Profile) -> OwnProfile {
    let text = |v: &Option<String>| Some(v.clone().unwrap_or_default());
    let name = p.display_name.clone().filter(|n| !n.trim().is_empty());
    let mut fields = ProfileValues {
        name: text(&name.clone().filter(|_| !p.name_from_account)),
        bio: text(&p.bio),
        avatar: text(&p.avatar),
        banner: text(&p.banner),
    };
    let to_confirm = p.to_confirm.clone().map(values_of);
    if let Some(asked) = &to_confirm {
        for (field, value) in [
            (&mut fields.name, &asked.name),
            (&mut fields.bio, &asked.bio),
            (&mut fields.avatar, &asked.avatar),
            (&mut fields.banner, &asked.banner),
        ] {
            if value.is_some() {
                field.clone_from(value);
            }
        }
    }
    let asked_name = to_confirm.as_ref().and_then(|c| some(c.name.as_ref()));
    OwnProfile {
        address: p.fid.clone(),
        display_name: asked_name
            .map(str::to_owned)
            .or(name)
            .unwrap_or_else(|| map::local_part(&p.fid).to_owned()),
        fields,
        to_confirm,
        invalid: p.state == sdk::ProfileState::Invalid,
        unsure: p.problem == Some(sdk::ProfileProblem::NoAnswer),
    }
}

/// The one line a card says about a profile that is not simply the person's word. A profile that
/// was never signed has none: every one starts so.
fn card_line(
    state: sdk::ProfileState,
    problem: Option<sdk::ProfileProblem>,
    outdated: bool,
) -> Option<&'static str> {
    use sdk::ProfileState as S;
    match state {
        S::Verified => (outdated || problem.is_some()).then_some(DOUBT_NOTE),
        S::Unchecked => Some(UNCHECKED_NOTE),
        S::Unsigned => {
            (problem == Some(sdk::ProfileProblem::SignedBefore)).then_some(SIGNED_BEFORE_NOTE)
        }
        S::Invalid => Some(INVALID_NOTE),
    }
}

fn values_of(p: sdk::ShownProfile) -> ProfileValues {
    ProfileValues {
        name: p.display_name,
        bio: p.bio,
        avatar: p.avatar,
        banner: p.banner,
    }
}

fn shown_of(v: ProfileValues) -> sdk::ShownProfile {
    sdk::ShownProfile {
        display_name: v.name,
        bio: v.bio,
        avatar: v.avatar,
        banner: v.banner,
    }
}

use super::call;

#[cfg(test)]
mod tests {
    use super::*;
    use harmony_core::persona::PersonaError;

    fn work() -> Verified {
        Verified {
            shown: PersonaShown {
                pid: "work".into(),
                display_name: Some("Night Owl".into()),
                avatar: None,
            },
            bio: Some("owls".into()),
            banner: None,
        }
    }

    #[test]
    fn a_card_says_in_one_line_what_is_not_right() {
        use sdk::ProfileProblem as P;
        use sdk::ProfileState as S;
        let line = |s, p| card_line(s, p, false);
        assert_eq!(
            line(S::Unsigned, Some(P::SignedBefore)),
            Some("This profile was signed before, but is not now.")
        );
        // Every profile was never signed at first.
        assert_eq!(line(S::Unsigned, None), None);
        assert_eq!(line(S::Verified, None), None);
        for why in [P::NoAnswer, P::InFuture] {
            assert_eq!(
                line(S::Unchecked, Some(why)),
                Some("Could not be checked just now.")
            );
            assert_eq!(line(S::Verified, Some(why)), Some(DOUBT_NOTE));
        }
        assert_eq!(card_line(S::Verified, None, true), Some(DOUBT_NOTE));
        assert_eq!(
            line(S::Invalid, Some(P::BadSignature)),
            Some("This profile is not right, so only the address is shown.")
        );
    }

    #[test]
    fn a_persona_that_cannot_be_checked_never_shows_the_account() {
        use PersonaRejected as R;
        let mut kept = HashMap::new();
        let key = || ("chat:g1".to_owned(), "ada@x.org".to_owned());
        for why in [R::Unknown, R::Untrusted, R::BadSignature, R::WrongScope] {
            let p = presented(&mut kept, key(), Err(why)).expect("not the account");
            assert!(p.shown.is_unchecked());
        }
        // Verified once: it stays while the check cannot be made, not when it fails.
        presented(&mut kept, key(), Ok(work()));
        let p = presented(&mut kept, key(), Err(R::Unknown)).unwrap();
        assert_eq!(
            (p.shown.pid.as_str(), p.bio.as_deref()),
            ("work", Some("owls"))
        );
        let p = presented(&mut kept, key(), Err(R::Untrusted)).unwrap();
        assert!(p.shown.is_unchecked());
        let p = presented(&mut kept, key(), Err(R::Unknown)).unwrap();
        assert!(p.shown.is_unchecked());
        // One that is over shows the account.
        presented(&mut kept, key(), Ok(work()));
        assert!(presented(&mut kept, key(), Err(R::Time(PersonaError::Expired))).is_none());
        let p = presented(&mut kept, key(), Err(R::Unknown)).unwrap();
        assert!(p.shown.is_unchecked());
    }
}
