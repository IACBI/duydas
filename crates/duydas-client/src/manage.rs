//! Running a server from the app: channels, who is in them, invites and roles (ADRs 0087 and 0088).
//!
//! What the user may do is for the server to say. [`Session::me`] tells beforehand, so that the app
//! offers only what will work, but it may have changed since.
//!
//! After [`Error::NoAnswer`], or [`Error::Refused`] with `INTERNAL`, nobody knows whether something
//! was done. What goes out again after a broken connection may even be refused, for example because
//! there were too many requests, although it was done the first time. To take someone in or out, to
//! give or take a role, and to ban someone can be asked for again. Before a channel, an invite or a
//! role is made again, the list says whether it is there.

use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_proto::requests::{
    Bans, Channel, ChannelId, Invite, Invites, MadeInvite, Me, Member, Members, NewChannel,
    NewInvite, NewMember, NewRole, Record, Role, Roles,
};

use crate::secret::{Secret, wipe_text};
use crate::server::{Again, Error};
use crate::session::Session;

#[cfg(test)]
pub(crate) mod tests;

/// No code of an invite is longer, by far.
const LONGEST_CODE: usize = 512;

impl Session {
    /// The user's name, and what they may do.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn me(&mut self) -> Result<Me, Error> {
        self.with_token(|server, token| server.get(token, "/v1/me"))
    }

    /// Makes a channel with the user in it.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn create_channel(&mut self, name: &str) -> Result<Channel, Error> {
        let new = NewChannel {
            name: name.to_owned(),
        };
        let made: Channel =
            self.with_token(|server, token| server.make(token, "/v1/channels", &new))?;
        // What the message says if the number is missing.
        if made.id == 0 {
            return Err(Error::NotDuydas(200));
        }
        Ok(made)
    }

    /// Who is in a channel that the user is in, by name.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn members(&mut self, channel: u64) -> Result<Vec<Member>, Error> {
        let path = format!("/v1/channels/{channel}/members");
        let members: Members = self.with_token(|server, token| server.get(token, &path))?;
        Ok(members.members)
    }

    /// Takes whoever has this name into a channel. It is no error if they are in it already.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `NO_SUCH_USER` if nobody has the name. See [`Error`].
    pub fn add_member(&mut self, channel: u64, name: &str) -> Result<(), Error> {
        self.take_in(&format!("/v1/channels/{channel}/members"), name)
    }

    /// Takes someone out of a channel. It is no error if they are not in it, except for the user
    /// themselves.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn remove_member(&mut self, channel: u64, user: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/channels/{channel}/members/{user}"))
    }

    /// Deletes a message, by its number in the channel. It is no error if it was deleted before. The
    /// [`Gateway`](crate::gateway::Gateway) tells it to everyone in the channel, also to this user.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn delete_message(&mut self, channel: u64, message: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/channels/{channel}/messages/{message}"))
    }

    /// Puts an emoji under a message, or takes it back, by the message's number in the channel. It is no
    /// error if it was so already. The [`Gateway`](crate::gateway::Gateway) tells it to everyone in the
    /// channel, also to this user.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn react(
        &mut self,
        channel: u64,
        message: u64,
        emoji: Emoji,
        add: bool,
    ) -> Result<(), Error> {
        let emoji = emoji.path();
        let path = format!("/v1/channels/{channel}/messages/{message}/reactions/{emoji}");
        if add {
            self.with_token(|server, token| server.put(token, &path))
        } else {
            self.remove(&path)
        }
    }

    /// Takes a user out of all channels, and takes their roles and invites. They can still sign in.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn remove_user(&mut self, user: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/users/{user}"))
    }

    /// The same, and the user cannot sign in any more. It is no error if they are banned already.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn ban(&mut self, user: u64) -> Result<(), Error> {
        let path = format!("/v1/bans/{user}");
        self.with_token(|server, token| server.put(token, &path))
    }

    /// Lets a banned user sign in again. It is no error if they are not banned.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn let_back(&mut self, user: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/bans/{user}"))
    }

    /// Those who are banned, the last one first, and whether there are more. For those who may ban.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn bans(&mut self) -> Result<Bans, Error> {
        self.with_token(|server, token| server.get(token, "/v1/bans"))
    }

    /// What users and the operator did to others, the newest first: at most `most` before the one
    /// with this number, if there is one. For administrators.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn record(&mut self, before: Option<u64>, most: u32) -> Result<Record, Error> {
        self.with_token(|server, token| server.record(token, before, most))
    }

    /// The invites that did not run out and are not used up, the oldest first: those of the user,
    /// and for an administrator those of all.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn invites(&mut self) -> Result<Vec<Invite>, Error> {
        let invites: Invites = self.with_token(|server, token| server.get(token, "/v1/invites"))?;
        Ok(invites.invites)
    }

    /// Makes an invite for so many accounts and days, into these channels. Gives its number and its
    /// code, which cannot be asked for again.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn create_invite(
        &mut self,
        accounts: u32,
        days: u32,
        channels: &[u64],
    ) -> Result<(u64, Secret), Error> {
        let new = NewInvite {
            accounts,
            days,
            channels: channels.iter().map(|&id| ChannelId { id }).collect(),
        };
        let made: Result<MadeInvite, _> =
            self.with_token(|server, token| server.make(token, "/v1/invites", &new));
        let MadeInvite { id, mut code } = made?;
        let looks_like_one =
            (1..=LONGEST_CODE).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_graphic());
        if !looks_like_one {
            wipe_text(&mut code);
            return Err(Error::NotDuydas(200));
        }
        Ok((id, Secret::new(code)))
    }

    /// Takes an invite back. Whoever used it stays.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn remove_invite(&mut self, invite: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/invites/{invite}"))
    }

    /// All roles, first the one that everyone has, then the oldest. For those who may give them.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn roles(&mut self) -> Result<Vec<Role>, Error> {
        let roles: Roles = self.with_token(|server, token| server.get(token, "/v1/roles"))?;
        Ok(roles.roles)
    }

    /// Makes a role that nobody has yet.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn create_role(&mut self, name: &str, permissions: Permissions) -> Result<Role, Error> {
        let new = new_role(name, permissions);
        self.with_token(|server, token| server.make(token, "/v1/roles", &new))
    }

    /// Gives a role this name and these permissions, in place of those it has.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn change_role(
        &mut self,
        role: u64,
        name: &str,
        permissions: Permissions,
    ) -> Result<(), Error> {
        let path = format!("/v1/roles/{role}");
        let new = new_role(name, permissions);
        self.with_token(|server, token| server.do_with("PUT", token, &path, &new, Again::Harmless))
    }

    /// Removes a role, also from those who have it.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn remove_role(&mut self, role: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/roles/{role}"))
    }

    /// Who has a role, by name. Not for the one that everyone has.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn role_members(&mut self, role: u64) -> Result<Vec<Member>, Error> {
        let path = format!("/v1/roles/{role}/members");
        let members: Members = self.with_token(|server, token| server.get(token, &path))?;
        Ok(members.members)
    }

    /// Gives a role to whoever has this name. It is no error if they have it already.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `NO_SUCH_USER` if nobody has the name. See [`Error`].
    pub fn give_role(&mut self, role: u64, name: &str) -> Result<(), Error> {
        self.take_in(&format!("/v1/roles/{role}/members"), name)
    }

    /// Takes a role from someone. It is no error if they do not have it.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn take_role(&mut self, role: u64, user: u64) -> Result<(), Error> {
        self.remove(&format!("/v1/roles/{role}/members/{user}"))
    }

    fn take_in(&mut self, path: &str, name: &str) -> Result<(), Error> {
        let new = NewMember {
            name: name.to_owned(),
        };
        self.with_token(|server, token| server.do_with("POST", token, path, &new, Again::Harmless))
    }

    /// Some of these are refused the second time, although they were done. So none goes out twice.
    fn remove(&mut self, path: &str) -> Result<(), Error> {
        self.with_token(|server, token| server.remove(token, path))
    }
}

fn new_role(name: &str, permissions: Permissions) -> NewRole {
    NewRole {
        name: name.to_owned(),
        permissions: permissions.bits(),
    }
}
