//! The pages that take the place of the messages: to run the server, with a new channel, who is in a
//! channel, invites, roles, and what is done to others, and to look after one's own account. What
//! they offer is what the user may do, as far as the app knows. The server looks at each request
//! itself.

use duydas_client::secret::Secret;
use duydas_core::permissions::Permissions;
use duydas_core::search::QueryError;
use duydas_core::{PasswordError, check_channel_name, check_user_name};
use duydas_i18n::{Key, Localizer, args, local_time};
use duydas_proto::requests::{Channel, Invite, Me, Member};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    Button, ButtonStyle, ContainerStyle, button, checkbox, column, container, horizontal_rule,
    pick_list, row, scrollable, text, text_input, virtual_list, wrap,
};
use duydas_toolkit::{Alignment, Element, Length, Padding, Theme, Weight};
use duydas_ui::tokens::{radius, space, text as type_scale};

use super::Message as AppMessage;
use super::conversation;
use super::icons;
use super::initial;
use crate::backend::{Command, Manage, Managed, Unmanaged};
use moderation::{Moderation, Out};
pub(super) use moderation::{in_row, labelled};
use password::NewPassword;
pub(crate) use password::PasswordMessage;
use roles::{RoleMessage, Roles};
use search::Search;
pub(crate) use search::SearchMessage;
use second_step::SecondStep;
pub(crate) use second_step::StepMessage;

mod moderation;
mod password;
mod roles;
mod search;
mod second_step;
pub(super) use second_step::is_blank;

/// For how many people an invite can be, and for how many days.
const ACCOUNTS: [u32; 5] = [1, 5, 10, 25, 100];
const DAYS: [u32; 5] = [1, 7, 30, 90, 365];

/// More invites than this have a list that scrolls by itself in the page, as making all of them
/// with every move of the pointer takes too long.
const MOST_INVITES_AT_ONCE: usize = 50;

const FORM_WIDTH: f32 = 480.0;

/// How wide a list of people and the like is at most: in a wider one the button in a row would be far
/// away from what it is about.
const LIST_WIDTH: f32 = 800.0;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Open(Page),
    Name(Action),
    CreateChannel,
    Person(Action),
    AddPerson,
    /// The user wants to take this person or invite away, and is asked first.
    Ask(u64),
    Keep,
    RemovePerson(u64),
    /// More than taking them out of the channel, which is asked about first.
    Choose(Out),
    TakeOut(Out, u64),
    LetBack(u64),
    /// The message with this number in the channel that is shown.
    DeleteWritten(u64),
    /// More of the record.
    Older,
    Accounts(u32),
    Days(u32),
    /// Chooses a channel for the invite, or not any more.
    Into(u64),
    CreateInvite,
    Copy(Copied),
    /// Whether that is on the clipboard now.
    Copied(bool),
    /// The user has the code.
    Hide,
    RemoveInvite(u64),
    Role(RoleMessage),
    Step(StepMessage),
    Password(PasswordMessage),
    Search(SearchMessage),
    /// Asks for the list of the page once more.
    Reload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Messages,
    /// What the user can choose for the app and their account.
    Settings,
    NewChannel,
    /// Those in the channel that is shown.
    People,
    Invites,
    Roles,
    /// Those who have this role.
    RolePeople(u64),
    /// To change this role, or to make a new one.
    RoleForm(Option<u64>),
    /// Who is banned.
    Bans,
    /// What was done to others.
    Record,
    /// Another password.
    Password,
    /// Codes from an authenticator app for signing in.
    SecondStep,
    /// Looks for messages.
    Search,
    /// One that was found, among those around it.
    Found,
}

impl Page {
    /// The page that leads to it, for which there is a button beside it.
    pub(crate) fn section(self) -> Self {
        match self {
            Self::RolePeople(_) | Self::RoleForm(_) => Self::Roles,
            Self::Password | Self::SecondStep => Self::Settings,
            Self::Found => Self::Search,
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Copied {
    Address,
    Code,
    /// The key for the user's authenticator app.
    Key,
    RecoveryCodes,
}

/// Something that comes from the server when its page is opened.
#[derive(Debug)]
enum List<T> {
    Loading,
    Here(Vec<T>),
    Failed,
}

impl<T> List<T> {
    fn has(&self, is: impl Fn(&T) -> bool) -> bool {
        match self {
            Self::Here(all) => all.iter().any(is),
            Self::Loading | Self::Failed => false,
        }
    }
}

/// What came of the last thing that the user did.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    /// The channel with this name is made, and will open.
    Made(String),
    /// Who, and the channel.
    Added(String, String),
    Removed(String, String),
    /// The code is on the page.
    Invited,
    TakenBack,
    Copied,
    /// Another program keeps the clipboard.
    NotCopied,
    ChannelName,
    /// Who, and the role.
    Given(String, String),
    Taken(String, String),
    RoleSaved,
    RoleRemoved,
    RoleName,
    OutOfServer(String),
    Banned(String),
    LetBack(String),
    MessageDeleted,
    /// The key for the user's app is on the page.
    KeyMade,
    /// The recovery codes are on the page.
    StepOn,
    StepOff,
    NoPassword,
    NoCode,
    /// It cannot be one.
    NewPassword(PasswordError),
    PasswordChanged,
    /// Told where the reason would mean nothing.
    PasswordNotChanged,
    /// Nothing can be found with this.
    Search(QueryError),
    Not(Manage, Unmanaged),
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keys {
    /// Where they are.
    Stay,
    /// The channel in the list with this id.
    Channel(u64),
    /// The name of this person in the call, which opens and closes the list of volumes.
    VolumeName(u64),
    /// That list.
    Volumes(u64),
    /// The first button below the list.
    Buttons,
    /// The button that opens the settings.
    Settings,
    /// The button that brings the messages back.
    Close,
    Field,
    /// The button that keeps what was asked about.
    Keep,
    /// The button that asked about it.
    Ask(u64),
    /// The button that answers this message.
    Reply(u64),
    /// The button that opens the choice of emoji below this message.
    Choice(u64),
    /// The first emoji of the choice.
    Emoji(u64),
    /// The button that shows this message, which was found in this channel.
    Found(u64, u64),
    /// The button that saves a role without a field for its name.
    Save,
    /// The button for a new role.
    New,
    /// The button for more of the record, or of what was found.
    More,
    /// The button that hides the code, or else the one that makes an invite.
    Invite,
    /// The field for a code beside the one for the password.
    Code,
    /// The field for the new password.
    NewPassword,
    /// The button that copies the recovery codes.
    RecoveryCodes,
}

/// What the pages have to know of the conversation.
#[derive(Clone, Copy)]
pub(super) struct Place<'a> {
    pub(super) shown: Option<u64>,
    pub(super) channels: &'a [Channel],
}

impl Place<'_> {
    fn name_of(&self, channel_id: u64) -> Option<String> {
        let channel = self.channels.iter().find(|c| c.id == channel_id);
        channel.map(|channel| channel.name.clone())
    }
}

pub(super) struct Pages {
    /// The address of the server, for those who are invited.
    server: String,
    me: Option<Me>,
    pub(super) page: Page,
    /// A change is on its way. Nothing else is changed until the answer is there.
    is_waiting: bool,
    outcome: Option<Outcome>,
    /// What a screen reader is still to be told of these.
    is_untold: bool,
    /// Nor of a list that did not come.
    is_failure_untold: bool,
    /// The user may not use the page any more.
    is_loss_untold: bool,
    /// It was turned on or off elsewhere.
    is_step_untold: bool,
    /// What the user is asked about: a person, an invite, a role, or beside no page a message.
    asked: Option<u64>,
    keys: (Keys, u64),
    /// Text for the clipboard.
    copy: Option<String>,

    name: Content,
    /// The channel that was made, until it is among those of the user.
    made: Option<u64>,
    /// The channel that the user left, until it is not among theirs any more.
    left: Option<u64>,

    person: Content,
    /// Those in this channel.
    people: (Option<u64>, List<Member>),
    /// Counts the changes to the lists, and to what the user is asked about one of their rows.
    revision: u64,

    accounts: u32,
    days: u32,
    into: Vec<u64>,
    /// The user changed that. Otherwise it is the channel that is shown.
    is_into_chosen: bool,
    code: Option<Secret>,
    invites: List<Invite>,

    roles: Roles,
    moderation: Moderation,
    step: SecondStep,
    password: NewPassword,
    search: Search,
    /// The server did not say whether it changed it.
    may_have_new_password: bool,
}

impl Pages {
    pub(super) fn new(server: String) -> Self {
        Self {
            server,
            me: None,
            page: Page::Messages,
            is_waiting: false,
            outcome: None,
            is_untold: false,
            is_failure_untold: false,
            is_loss_untold: false,
            is_step_untold: false,
            asked: None,
            keys: (Keys::Field, 0),
            copy: None,
            name: Content::new(),
            made: None,
            left: None,
            person: Content::new(),
            people: (None, List::Loading),
            revision: 0,
            accounts: ACCOUNTS[0],
            days: DAYS[1],
            into: Vec::new(),
            is_into_chosen: false,
            code: None,
            invites: List::Loading,
            roles: Roles::new(),
            moderation: Moderation::new(),
            step: SecondStep::new(),
            password: NewPassword::new(),
            search: Search::new(),
            may_have_new_password: false,
        }
    }

    pub(super) fn may(&self, permission: Permissions) -> bool {
        self.me.as_ref().is_some_and(|me| {
            let own = Permissions::from_bits_truncate(me.permissions);
            Permissions::effective([&own]).allows(permission)
        })
    }

    /// Back to the messages, with nothing left of what was done last.
    pub(super) fn close(&mut self) {
        self.page = Page::Messages;
        self.outcome = None;
        self.asked = None;
        self.made = None;
        // The number of a person or a message can be that of another message too.
        self.keys.0 = Keys::Stay;
        self.step.leave();
        self.password = NewPassword::new();
        self.leave_around();
    }

    /// What the user was asked about beside no page is not there any more.
    pub(super) fn stop_asking(&mut self) {
        self.asked = None;
        self.revision += 1;
    }

    /// The channel that was shown is not any more.
    pub(super) fn channel_left(&mut self, channel_id: u64, first: Option<u64>) {
        let is_wanted = self.left.take() == Some(channel_id);
        if self.page == Page::People {
            self.close();
            // Not if others took them out: they may be typing, and Enter would open a channel.
            if is_wanted {
                self.send_keys_to_channels(first);
            }
        }
    }

    /// Whoever left a channel while they look at another one does not wait for it to go.
    pub(super) fn channels_are(&mut self, channels: &[Channel], shown: Option<u64>) {
        let is_waited_for =
            |id: &u64| shown == Some(*id) || channels.iter().any(|channel| channel.id == *id);
        self.left = self.left.filter(is_waited_for);
        self.search_in(channels);
    }

    /// There is no composer to take the keys: they go to the first channel, if there is one. It is
    /// that one also when another comes before it later, as the user may be typing by then.
    pub(super) fn send_keys_to_channels(&mut self, first: Option<u64>) {
        // Before it is known who the user is, no page about the server is offered.
        let otherwise = if self.me.is_some() {
            Keys::Buttons
        } else {
            Keys::Settings
        };
        self.send_keys(first.map_or(otherwise, Keys::Channel));
    }

    pub(super) fn settings_focus(&self) -> Option<u64> {
        self.focus(Keys::Settings)
    }

    /// For the button of this channel in the list.
    pub(super) fn channel_focus(&self, channel_id: u64) -> Option<u64> {
        self.focus(Keys::Channel(channel_id))
    }

    /// The keys go along when a list of volumes opens or closes, also if a screen reader pressed.
    pub(super) fn send_keys_to_volume(&mut self, user_id: u64, is_open: bool) {
        self.send_keys(if is_open {
            Keys::Volumes(user_id)
        } else {
            Keys::VolumeName(user_id)
        });
    }

    /// For the name of this person in the call, and for the list of volumes below it.
    pub(super) fn volume_focus(&self, user_id: u64) -> (Option<u64>, Option<u64>) {
        let (name, list) = (Keys::VolumeName(user_id), Keys::Volumes(user_id));
        (self.focus(name), self.focus(list))
    }

    /// The channel in the list that gets the keys, and which time that is.
    pub(super) fn channel_with_keys(&self) -> Option<(u64, u64)> {
        match self.keys {
            (Keys::Channel(id), revision) => Some((id, revision)),
            _ => None,
        }
    }

    fn focus(&self, on: Keys) -> Option<u64> {
        let (keys, revision) = self.keys;
        (keys == on).then_some(revision)
    }

    /// The channel that the user made and waits for, once it is among these.
    pub(super) fn take_made(&mut self, channels: &[Channel]) -> Option<u64> {
        self.made
            .take_if(|made| channels.iter().any(|c| c.id == *made))
    }

    pub(super) fn take_copy(&mut self) -> Option<String> {
        self.copy.take()
    }

    fn send_keys(&mut self, to: Keys) {
        self.keys = (to, self.keys.1 + 1);
    }

    /// Where the keys go after an answer: the button that was pressed did nothing meanwhile, and
    /// lost them. Not if the user has gone on to something else.
    fn send_keys_on(&mut self, page: Page, to: Keys) {
        if self.page == page {
            self.send_keys(to);
        }
    }

    /// What had the keys is gone, and not by what the user did last. If that may have been a field,
    /// they go nowhere: the user may be typing, and the next space or Enter would press a button.
    fn send_keys_away(&mut self) {
        let may_type = matches!(
            self.keys.0,
            Keys::Field | Keys::NewPassword | Keys::Code | Keys::Stay
        );
        self.send_keys(if may_type { Keys::Stay } else { Keys::Close });
    }

    /// Whether the page has a field to type in.
    fn has_field(&self) -> bool {
        match self.page {
            Page::NewChannel | Page::SecondStep | Page::Search => true,
            Page::Password => !matches!(self.outcome, Some(Outcome::PasswordChanged)),
            Page::People => self.may(Permissions::MANAGE_CHANNELS),
            Page::Messages
            | Page::Settings
            | Page::Invites
            | Page::Bans
            | Page::Record
            | Page::Found => false,
            Page::Roles | Page::RolePeople(_) | Page::RoleForm(_) => self.has_field_for_roles(),
        }
    }

    /// After a list came: what the user was asked about, or the button that asked, may not be in it
    /// any more. The user may have gone on to the field by then.
    fn settle_keys(&mut self) {
        let id = match (self.asked, self.keys.0) {
            (Some(id), _) | (None, Keys::Ask(id)) => id,
            _ => return,
        };
        let is_there = match self.page {
            Page::People => self.people.1.has(|member| member.user_id == id),
            Page::Invites => self.invites.has(|invite| invite.id == id),
            Page::Bans => self.has_ban(id),
            Page::Roles | Page::RolePeople(_) => self.has_in_roles(id),
            // The list is of a page that was closed. What is asked about messages is not in one.
            Page::Messages
            | Page::Settings
            | Page::NewChannel
            | Page::Record
            | Page::RoleForm(_)
            | Page::Password
            | Page::SecondStep
            | Page::Search
            | Page::Found => return,
        };
        if !is_there {
            self.asked = None;
            self.revision += 1;
            self.send_keys_to_start();
        }
    }

    pub(super) fn send_keys_to_start(&mut self) {
        let start = if self.page == Page::SecondStep && self.step.has_codes() {
            Keys::RecoveryCodes
        } else if self.has_field() {
            Keys::Field
        } else {
            Keys::Close
        };
        self.send_keys(start);
    }

    fn tell(&mut self, outcome: Outcome) {
        self.outcome = Some(outcome);
        self.is_untold = true;
    }

    /// Asks for a change, unless another one is on its way.
    fn change(&mut self, what: Manage) -> Option<Command> {
        if self.is_waiting {
            return None;
        }
        self.is_waiting = true;
        self.outcome = None;
        if self.asked.is_some() {
            // They are on the button that was pressed, also if the user typed before.
            self.keys.0 = Keys::Close;
        }
        Some(Command::Manage(what))
    }

    pub(super) fn update(&mut self, message: Message, place: Place<'_>) -> Option<Command> {
        match message {
            Message::Open(page) => return self.open(page, place),
            Message::Name(action) => {
                self.name.perform(action);
                self.keys.0 = Keys::Stay;
            }
            Message::CreateChannel => {
                // The one before is still to open.
                if self.made.is_some() {
                    return None;
                }
                let name = line(&self.name);
                if check_channel_name(&name).is_err() {
                    self.tell(Outcome::ChannelName);
                    self.send_keys(Keys::Field);
                    return None;
                }
                return self.change(Manage::CreateChannel(name));
            }
            Message::Person(action) => {
                self.person.perform(action);
                self.keys.0 = Keys::Stay;
            }
            Message::AddPerson => {
                let channel_id = place.shown?;
                let typed = self.person.text().trim();
                if typed.is_empty() {
                    self.send_keys(Keys::Field);
                    return None;
                }
                // As when signing in.
                let name = typed.to_ascii_lowercase();
                if check_user_name(&name).is_err() {
                    // Nobody can have it, so nobody has to be asked. It may be very long.
                    let name = typed.chars().take(40).collect();
                    let add = Manage::AddMember { channel_id, name };
                    self.tell(Outcome::Not(add, Unmanaged::NoSuchUser));
                    return None;
                }
                return self.change(Manage::AddMember { channel_id, name });
            }
            Message::Ask(id) => {
                self.asked = Some(id);
                self.moderation.out = None;
                self.outcome = None;
                self.send_keys(Keys::Keep);
                self.revision += 1;
            }
            Message::Keep => {
                if let Some(id) = self.asked.take() {
                    self.send_keys(Keys::Ask(id));
                }
                self.revision += 1;
            }
            Message::RemovePerson(user_id) => {
                let channel_id = place.shown?;
                let who = if self.is_me(user_id) {
                    Manage::Leave {
                        channel_id,
                        user_id,
                    }
                } else {
                    Manage::RemoveMember {
                        channel_id,
                        user_id,
                        name: self.name_of(user_id)?,
                    }
                };
                return self.change(who);
            }
            Message::Choose(out) => self.choose_out(out),
            Message::TakeOut(out, user_id) => return self.take_out_of_server(out, user_id),
            Message::LetBack(user_id) => return self.let_back(user_id),
            Message::DeleteWritten(sequence) => {
                return self.change(Manage::DeleteMessage {
                    channel_id: place.shown?,
                    sequence,
                });
            }
            Message::Older => return self.load_older(),
            Message::Accounts(accounts) => self.accounts = accounts,
            Message::Days(days) => self.days = days,
            Message::Into(channel_id) => {
                self.is_into_chosen = true;
                if self.into.contains(&channel_id) {
                    self.into.retain(|id| *id != channel_id);
                } else {
                    self.into.push(channel_id);
                }
            }
            Message::CreateInvite => {
                self.keep_known(place);
                return self.change(Manage::CreateInvite {
                    accounts: self.accounts,
                    days: self.days,
                    channels: self.into.clone(),
                });
            }
            Message::Copy(what) => {
                self.copy = match what {
                    Copied::Address => Some(self.server.clone()),
                    Copied::Code => self.code.as_ref().map(|code| code.text().to_owned()),
                    Copied::Key => self.step.key(),
                    Copied::RecoveryCodes => self.step.codes(),
                };
            }
            Message::Copied(is_there) => self.tell(if is_there {
                Outcome::Copied
            } else {
                Outcome::NotCopied
            }),
            Message::Hide => {
                self.code = None;
                self.outcome = None;
                self.send_keys(Keys::Invite);
            }
            Message::RemoveInvite(id) => return self.change(Manage::RemoveInvite(id)),
            Message::Role(message) => return self.update_roles(message),
            Message::Step(message) => return self.update_step(message),
            Message::Password(message) => return self.update_password(message),
            Message::Search(message) => return self.update_search(message, place),
            Message::Reload => {
                // The button goes away.
                self.send_keys(Keys::Close);
                return self.load(place.shown);
            }
        }
        None
    }

    fn open(&mut self, page: Page, place: Place<'_>) -> Option<Command> {
        self.close();
        self.page = page;
        self.is_untold = false;
        // The button that opened the page may be gone, and the keys would be nowhere.
        self.open_roles();
        self.send_keys_to_start();
        if page == Page::Invites {
            self.keep_known(place);
            self.choose_shown(place);
        }
        self.load(place.shown)
    }

    /// They were most likely looking at the channel that they invite to.
    fn choose_shown(&mut self, place: Place<'_>) {
        if !self.is_into_chosen {
            self.into = place.shown.into_iter().collect();
        }
    }

    /// Channels that the user is not in any more are not on the page, and cannot be chosen.
    fn keep_known(&mut self, place: Place<'_>) {
        self.into
            .retain(|id| place.channels.iter().any(|channel| channel.id == *id));
    }

    /// Has the list of the page come. The one that is there stays until then.
    fn load(&mut self, shown: Option<u64>) -> Option<Command> {
        match self.page {
            Page::Messages
            | Page::Settings
            | Page::NewChannel
            | Page::Password
            | Page::SecondStep => None,
            Page::People => {
                let channel_id = shown?;
                let is_here = self.people.0 == shown && matches!(self.people.1, List::Here(_));
                if !is_here {
                    self.people = (shown, List::Loading);
                }
                Some(Command::Manage(Manage::Members(channel_id)))
            }
            Page::Invites => {
                if !matches!(self.invites, List::Here(_)) {
                    self.invites = List::Loading;
                }
                Some(Command::Manage(Manage::Invites))
            }
            Page::Roles | Page::RolePeople(_) | Page::RoleForm(_) => self.load_roles(),
            Page::Bans | Page::Record => self.load_moderation(),
            Page::Search | Page::Found => self.load_search(),
        }
    }

    pub(super) fn know(&mut self, me: Me) {
        let could = self.may(Permissions::MANAGE_CHANNELS);
        let could_see = self.is_guarded() && self.may_see();
        let was_admin = self.may(Permissions::ADMINISTRATOR);
        let asked = self.asked.filter(|_| self.page == Page::People);
        let outs = asked.map(|id| self.outs(id));
        let could_take_out = self.may_take_out();
        self.know_step(me.has_authenticator);
        self.me = Some(me);
        self.revision += 1;
        // The field and the buttons are gone, one of which had the keys.
        let lost_field = could && !self.may(Permissions::MANAGE_CHANNELS);
        let lost_buttons = could_take_out && !self.may_take_out();
        // The question is not the same any more.
        let lost_choice = asked.map(|id| self.outs(id)) != outs;
        let lost_people = self.page == Page::People && (lost_field || lost_buttons || lost_choice);
        let lost_page = could_see && !self.may_see();
        self.is_loss_untold |= lost_page;
        let is_less = was_admin && !self.may(Permissions::ADMINISTRATOR);
        if lost_people || lost_page || (is_less && self.page == Page::Roles) {
            self.asked = None;
            self.send_keys_away();
        }
    }

    /// Whether there is something to do to those in a channel.
    fn may_take_out(&self) -> bool {
        // Nobody has the number 0.
        !self.outs(0).is_empty()
    }

    /// What someone on the page is called.
    fn name_of(&self, user_id: u64) -> Option<String> {
        let List::Here(members) = &self.people.1 else {
            return None;
        };
        let member = members.iter().find(|member| member.user_id == user_id);
        member.map(|member| member.name.clone())
    }

    pub(super) fn is_me(&self, user_id: u64) -> bool {
        self.me.as_ref().is_some_and(|me| me.user_id == user_id)
    }

    pub(super) fn hear(
        &mut self,
        what: Manage,
        mut answer: Result<Managed, Unmanaged>,
        place: Place<'_>,
    ) -> Option<Command> {
        self.hear_roles(&what, &mut answer);
        self.hear_moderation(&what, &mut answer);
        match (&what, answer) {
            (Manage::Roles | Manage::RoleMembers(_) | Manage::Bans | Manage::Record(_), _) => {
                self.settle_keys();
                None
            }
            (Manage::Search { .. } | Manage::Around { .. }, answer) => {
                self.hear_search(&what, answer, place);
                None
            }
            (Manage::Members(channel_id), answer) => {
                // Not if another channel is on the page by now.
                if self.people.0 == Some(*channel_id) {
                    self.people.1 = match answer {
                        Ok(Managed::Members(members)) => List::Here(members),
                        _ => List::Failed,
                    };
                    self.revision += 1;
                    self.is_failure_untold =
                        self.page == Page::People && matches!(self.people.1, List::Failed);
                }
                self.settle_keys();
                None
            }
            (Manage::Invites, answer) => {
                self.invites = match answer {
                    Ok(Managed::Invites(invites)) => List::Here(invites),
                    _ => List::Failed,
                };
                self.revision += 1;
                self.is_failure_untold =
                    self.page == Page::Invites && matches!(self.invites, List::Failed);
                self.settle_keys();
                None
            }
            (_, Ok(done)) => self.done(what, done, place),
            (_, Err(why)) => {
                self.is_waiting = false;
                match &what {
                    Manage::CreateChannel(_) => self.send_keys_on(Page::NewChannel, Keys::Field),
                    Manage::AddMember { .. } => self.send_keys_on(Page::People, Keys::Field),
                    Manage::CreateInvite { .. } => self.send_keys_on(Page::Invites, Keys::Invite),
                    Manage::RemoveMember { .. }
                    | Manage::Leave { .. }
                    | Manage::RemoveUser { .. }
                    | Manage::Ban { .. }
                    | Manage::LetBack { .. }
                    | Manage::DeleteMessage { .. }
                    | Manage::RemoveInvite(_) => {
                        self.close_question();
                    }
                    Manage::NewAuthenticator(_)
                    | Manage::ConfirmAuthenticator(_)
                    | Manage::RemoveAuthenticator { .. } => {
                        if !self.step_not_done(&what, why) {
                            return None;
                        }
                    }
                    Manage::ChangePassword { .. } => {
                        if let Some(outcome) = self.password_not_done(why) {
                            self.tell(outcome);
                            return None;
                        }
                    }
                    _ => self.role_not_done(&what, why),
                }
                self.tell(Outcome::Not(what.without_secrets(), why));
                // It may show what became of it, or who is not there any more.
                match why {
                    Unmanaged::MayBeDone | Unmanaged::NotAllowed => self.load(place.shown),
                    _ => None,
                }
            }
        }
    }

    /// To the button on a message that answers it.
    pub(super) fn send_keys_to_message(&mut self, sequence: u64) {
        self.send_keys(Keys::Reply(sequence));
    }

    /// To the button on a message that opens the choice of emoji.
    pub(super) fn send_keys_to_choice(&mut self, sequence: u64) {
        self.send_keys(Keys::Choice(sequence));
    }

    /// To the first emoji of the choice below a message.
    pub(super) fn send_keys_to_emoji(&mut self, sequence: u64) {
        self.send_keys(Keys::Emoji(sequence));
    }

    pub(super) fn forget_outcome(&mut self) {
        self.outcome = None;
    }

    /// Something that is not waited for did not work.
    pub(super) fn not_done(&mut self, what: Manage, why: Unmanaged) {
        self.tell(Outcome::Not(what, why));
    }

    /// The messages are others, and one may have the number of the one that was to get the keys.
    pub(super) fn forget_message(&mut self) {
        if matches!(
            self.keys.0,
            Keys::Reply(_) | Keys::Choice(_) | Keys::Emoji(_)
        ) {
            self.keep_keys();
        }
    }

    /// The user types, so what comes later does not take the keys away.
    pub(super) fn keep_keys(&mut self) {
        self.keys.0 = Keys::Stay;
    }

    /// What is beside the messages is all made anew. What got the keys there would take them again,
    /// wherever the user has gone since.
    pub(super) fn keep_side_keys(&mut self) {
        if let Keys::Channel(_) | Keys::VolumeName(_) | Keys::Volumes(_) | Keys::Buttons =
            self.keys.0
        {
            self.keep_keys();
        }
    }

    /// Whether the keys were last sent to a question, or to where they wait for its answer.
    pub(super) fn has_question_keys(&self) -> bool {
        matches!(self.keys.0, Keys::Ask(_) | Keys::Keep | Keys::Close)
    }

    /// A question that was answered goes away, and the button with the keys goes with it. The user
    /// may have gone on to something else by then.
    fn close_question(&mut self) {
        if let Some(id) = self.asked.take() {
            if self.has_question_keys() {
                self.send_keys(Keys::Ask(id));
            }
            self.revision += 1;
        }
    }

    fn done(&mut self, what: Manage, done: Managed, place: Place<'_>) -> Option<Command> {
        self.is_waiting = false;
        match what {
            Manage::CreateChannel(name) => {
                // Not what was typed since.
                if line(&self.name) == name {
                    self.name = Content::new();
                }
                // Whoever has gone on to something else is not brought there.
                if let (Page::NewChannel, Managed::Channel(id)) = (self.page, done) {
                    self.made = Some(id);
                }
                self.tell(Outcome::Made(name));
                return None;
            }
            Manage::AddMember { channel_id, name } => {
                if self.person.text().trim().to_ascii_lowercase() == name {
                    self.person = Content::new();
                }
                self.send_keys_on(Page::People, Keys::Field);
                if let Some(channel) = place.name_of(channel_id) {
                    self.tell(Outcome::Added(name, channel));
                }
            }
            Manage::RemoveMember {
                channel_id,
                user_id,
                name,
            } => {
                self.asked = None;
                self.send_keys_on(Page::People, Keys::Field);
                self.take_out(channel_id, user_id);
                if let Some(channel) = place.name_of(channel_id) {
                    self.tell(Outcome::Removed(name, channel));
                }
            }
            // The page goes with the channel.
            Manage::Leave {
                channel_id,
                user_id,
            } => {
                self.asked = None;
                self.left = Some(channel_id);
                self.take_out(channel_id, user_id);
                self.send_keys_on(Page::People, Keys::Close);
                return None;
            }
            Manage::CreateInvite { .. } => {
                if let Managed::Invite(code) = done {
                    self.code = Some(code);
                }
                // The next one is for others.
                self.is_into_chosen = false;
                self.choose_shown(place);
                self.send_keys_on(Page::Invites, Keys::Invite);
                self.tell(Outcome::Invited);
            }
            Manage::RemoveInvite(id) => {
                self.asked = None;
                self.send_keys_on(Page::Invites, Keys::Invite);
                if let List::Here(invites) = &mut self.invites {
                    invites.retain(|invite| invite.id != id);
                    self.revision += 1;
                }
                self.tell(Outcome::TakenBack);
            }
            Manage::DeleteMessage { .. } => {
                self.asked = None;
                self.revision += 1;
                self.tell(Outcome::MessageDeleted);
                return None;
            }
            Manage::RemoveUser { .. } | Manage::Ban { .. } | Manage::LetBack { .. } => {
                return self.moderation_done(what, place.shown);
            }
            Manage::NewAuthenticator(_)
            | Manage::ConfirmAuthenticator(_)
            | Manage::RemoveAuthenticator { .. } => {
                self.step_done(done);
                return None;
            }
            Manage::ChangePassword { .. } => {
                self.password_done();
                return None;
            }
            Manage::Members(_) | Manage::Invites => {}
            _ => return self.role_done(what),
        }
        self.load(place.shown)
    }

    fn take_out(&mut self, channel_id: u64, user_id: u64) {
        if let (of, List::Here(members)) = &mut self.people
            && *of == Some(channel_id)
        {
            members.retain(|member| member.user_id != user_id);
            self.revision += 1;
        }
    }

    /// What a screen reader is to be told, once.
    pub(super) fn take_alerts(&mut self, l: &Localizer) -> Vec<String> {
        let is_untold = std::mem::take(&mut self.is_untold);
        let outcome = self.outcome.as_ref().filter(|_| is_untold);
        let outcome = outcome.map(|outcome| self.said(l, outcome));
        let is_failure_untold = std::mem::take(&mut self.is_failure_untold);
        let failure = is_failure_untold.then(|| l.tr(Key::ListFailed));
        let is_loss_untold = std::mem::take(&mut self.is_loss_untold);
        let loss = is_loss_untold.then(|| l.tr(Key::ManageNotAllowed));
        // The answer to the last request may have said so already.
        let last = self.outcome.as_ref().map(|outcome| self.said(l, outcome));
        let loss = loss.filter(|loss| last.as_ref() != Some(loss));
        let is_step_untold = std::mem::take(&mut self.is_step_untold);
        let step = is_step_untold.then(|| l.tr(self.step_is()));
        let is_wait_untold = std::mem::take(&mut self.roles.is_wait_untold);
        let wait = is_wait_untold.then(|| l.tr(Key::ListLoading));
        let came = self.take_came(l);
        let alerts = outcome.into_iter().chain(failure).chain(loss).chain(step);
        let found = self.take_found_came(l);
        let alerts = alerts.chain(wait).chain(came).chain(found);
        alerts.collect()
    }

    /// What the page is called, if it is not the messages.
    pub(super) fn title(&self, l: &Localizer, channel: &str) -> Option<String> {
        match self.page {
            Page::Messages => None,
            Page::Settings => Some(l.tr(Key::SettingsTitle)),
            Page::NewChannel => Some(l.tr(Key::ChannelNew)),
            Page::People => Some(l.tr_args(Key::PeopleHeading, &args!(channel = channel))),
            Page::Invites => Some(l.tr(Key::InvitesHeading)),
            Page::Roles | Page::RolePeople(_) | Page::RoleForm(_) => Some(self.role_title(l)),
            Page::Bans => Some(l.tr(Key::BansHeading)),
            Page::Record => Some(l.tr(Key::RecordHeading)),
            Page::Password => Some(l.tr(Key::PasswordChangeHeading)),
            Page::SecondStep => Some(l.tr(Key::SecondStepHeading)),
            Page::Search => Some(l.tr(Key::SearchHeading)),
            Page::Found => {
                let channel = args!(channel = self.search.channel());
                Some(l.tr_args(Key::SearchAroundHeading, &channel))
            }
        }
    }

    /// Back to the settings, if the page was opened from there.
    pub(super) fn go_back(&mut self) -> bool {
        let is_from_settings = self.leads_to_settings();
        if is_from_settings {
            self.close();
            self.page = Page::Settings;
            self.send_keys_to_start();
        }
        is_from_settings
    }

    fn leads_to_settings(&self) -> bool {
        matches!(self.page, Page::Password | Page::SecondStep)
    }

    /// The buttons that open the pages about the user's own account, once it is known.
    pub(super) fn account_buttons<'a>(&self, l: &Localizer) -> Vec<Element<'a, AppMessage>> {
        let pages = [
            (Key::PasswordChangeHeading, Page::Password),
            (Key::SecondStepHeading, Page::SecondStep),
        ];
        let open = |(key, page): (Key, Page)| {
            let open = act(l.tr(key), ButtonStyle::Secondary, Some(Message::Open(page)));
            Element::from(open).key(key.id())
        };
        let pages = pages.into_iter().filter(|_| self.me.is_some());
        pages.map(open).collect()
    }

    /// Whether there are any [`buttons`](Self::buttons): the first one is for everybody.
    pub(super) fn has_buttons(&self) -> bool {
        self.me.is_some()
    }

    /// The buttons that open the pages about the whole server.
    pub(super) fn buttons(&self, l: &Localizer) -> Option<Element<'_, AppMessage>> {
        let mut focus = self.focus(Keys::Buttons);
        let mut open = |is_offered: bool, icon, key, page| {
            is_offered.then(|| {
                let mut open = button(icons::with_text(icon, l.tr(key), Length::Fill))
                    .style(if self.page.section() == page {
                        ButtonStyle::RowOpen
                    } else {
                        ButtonStyle::Row
                    })
                    .on_press(manage(Message::Open(page)))
                    .width(Length::Fill)
                    .padding(Padding::symmetric(space::SM, space::MD));
                if let Some(revision) = focus.take() {
                    open = open.focus(revision);
                }
                Element::from(open).key(key.id())
            })
        };
        let buttons = [
            open(
                self.me.is_some(),
                &icons::SEARCH,
                Key::SearchHeading,
                Page::Search,
            ),
            open(
                self.may(Permissions::MANAGE_CHANNELS),
                &icons::NEW_CHANNEL,
                Key::ChannelNew,
                Page::NewChannel,
            ),
            open(
                self.may(Permissions::CREATE_INVITES),
                &icons::INVITES,
                Key::InvitesHeading,
                Page::Invites,
            ),
            open(
                self.may(Permissions::MANAGE_ROLES),
                &icons::ROLES,
                Key::RolesHeading,
                Page::Roles,
            ),
            open(
                self.may(Permissions::BAN_MEMBERS),
                &icons::BANS,
                Key::BansHeading,
                Page::Bans,
            ),
            open(
                self.may(Permissions::ADMINISTRATOR),
                &icons::RECORD,
                Key::RecordHeading,
                Page::Record,
            ),
        ];
        let mut buttons = buttons.into_iter().flatten().peekable();
        buttons.peek()?;
        Some(column(buttons).width(Length::Fill).into())
    }

    /// What the page is called, and the button that closes it.
    fn top<'a>(&self, l: &Localizer, channel: &str) -> Vec<Element<'a, AppMessage>> {
        let title = text(self.title(l, channel).unwrap_or_default())
            .size(type_scale::TITLE)
            .heading(1)
            .weight(Weight::Semibold)
            .width(Length::Fill);
        let back = if self.leads_to_settings() {
            Key::PageCloseToSettings
        } else {
            Key::PageClose
        };
        let close = button(text(l.tr(back)))
            .style(ButtonStyle::Secondary)
            .on_press(AppMessage::Conversation(conversation::Message::Close))
            .padding(Padding::symmetric(space::SM, space::MD));
        // There the button that leads back to the search has them.
        let close = if self.page == Page::Found {
            Element::from(close)
        } else {
            self.with_keys(close, Keys::Close)
        };
        let is_in_roles = matches!(self.page, Page::RolePeople(_) | Page::RoleForm(_));
        let roles = is_in_roles.then(|| {
            let back = Some(Message::Open(Page::Roles));
            let back = act(l.tr(Key::RolesBack), ButtonStyle::Secondary, back);
            Element::from(back).key("back")
        });
        let found = (self.page == Page::Found).then(|| {
            let back = Some(Message::Search(SearchMessage::Back));
            let back = act(l.tr(Key::SearchBack), ButtonStyle::Secondary, back);
            self.with_keys(back, Keys::Close)
        });
        let first = roles.or(found);
        let buttons = wrap(first.into_iter().chain([close.key("close")])).spacing(space::SM);
        vec![
            Element::from(title).key("title"),
            Element::from(buttons).key("buttons"),
        ]
    }

    /// The page with the settings, which are the app's.
    pub(super) fn settings<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        settings: Element<'a, AppMessage>,
    ) -> Element<'a, AppMessage> {
        let mut parts = self.top(l, "");
        // The answer to something that was done on another page may come only now.
        parts.extend(self.outcome(l, theme));
        parts.push(settings.key("settings"));
        let parts = column(parts)
            .spacing(space::MD)
            .padding(space::XL)
            .width(Length::Fill);
        let page = scrollable(parts).width(Length::Fill).height(Length::Fill);
        Element::from(page).key("settings")
    }

    pub(super) fn view<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        place: Place<'a>,
        channel: &str,
    ) -> Element<'a, AppMessage> {
        let mut parts = self.top(l, channel);
        let page = match self.page {
            Page::Messages | Page::Settings | Page::NewChannel => self.channel_page(l, theme),
            // Their lists scroll by themselves.
            Page::People
            | Page::RolePeople(_)
            | Page::Bans
            | Page::Record
            | Page::Search
            | Page::Found => {
                parts.extend(match self.page {
                    Page::People => self.people_page(l, theme),
                    Page::Bans => self.bans_page(l, theme),
                    Page::Record => self.record_page(l, theme),
                    Page::Search => self.search_page(l, theme, place),
                    Page::Found => self.found_page(l, theme),
                    _ => self.roles_page(l, theme),
                });
                let parts = column(parts)
                    .spacing(space::MD)
                    .width(Length::Fill)
                    .height(Length::Fill);
                return container(container(parts).max_width(LIST_WIDTH))
                    .padding(space::XL)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into();
            }
            Page::Invites => self.invites_page(l, theme, place),
            Page::Roles | Page::RoleForm(_) => self.roles_page(l, theme),
            Page::Password => self.password_page(l, theme),
            Page::SecondStep => self.step_page(l, theme),
        };
        parts.extend(page);
        let parts = column(parts).spacing(space::MD).width(Length::Fill);
        let parts = container(container(parts).max_width(LIST_WIDTH))
            .padding(space::XL)
            .width(Length::Fill);
        let page = scrollable(parts).width(Length::Fill).height(Length::Fill);
        Element::from(page).key(match self.page {
            Page::Invites => "invites",
            Page::Roles => "roles",
            Page::RoleForm(_) => "role",
            Page::Password => "password",
            Page::SecondStep => "second-step",
            _ => "new",
        })
    }

    /// What came of the last thing that the user did.
    pub(super) fn outcome<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
    ) -> Option<Element<'a, AppMessage>> {
        let outcome = self.outcome.as_ref()?;
        let is_wrong = matches!(
            outcome,
            Outcome::ChannelName
                | Outcome::RoleName
                | Outcome::NotCopied
                | Outcome::NoPassword
                | Outcome::NoCode
                | Outcome::NewPassword(_)
                | Outcome::PasswordNotChanged
                | Outcome::Search(_)
                | Outcome::Not(..)
        );
        let is_shown = match outcome {
            // The page itself says that there is a new invite.
            Outcome::Invited => self.page != Page::Invites,
            Outcome::KeyMade => false,
            Outcome::StepOn | Outcome::Not(_, Unmanaged::HasAuthenticator) => {
                self.page != Page::SecondStep
            }
            // They have to know it, wherever they are by then.
            Outcome::PasswordChanged => true,
            // Beside the messages there is only what the user has to know.
            _ => is_wrong || self.page != Page::Messages,
        };
        if !is_shown {
            return None;
        }
        let color = if is_wrong { theme.danger } else { theme.text };
        Some(Element::from(text(self.said(l, outcome)).color(color)).key("outcome"))
    }

    fn input<'a>(
        &self,
        l: &Localizer,
        label: Key,
        content: &'a Content,
        edit: fn(Action) -> Message,
        submit: Message,
    ) -> Element<'a, AppMessage> {
        self.field(l, label, content, Keys::Field, edit, submit)
            .key("field")
    }

    /// A field that has the keys when they are `whose`.
    fn field<'a>(
        &self,
        l: &Localizer,
        label: Key,
        content: &'a Content,
        whose: Keys,
        edit: fn(Action) -> Message,
        submit: Message,
    ) -> Element<'a, AppMessage> {
        let input = text_input(content)
            .label(l.tr(label))
            .size(type_scale::BODY)
            .padding(space::MD)
            .on_action(move |action| manage(edit(action)))
            .on_submit(manage(submit))
            // A recovery code is as good as a password, but whoever types a code has to see it.
            .reveal(label == Key::Code);
        // What was found can go away while the user is at it.
        let input = input.catch_focus(label == Key::SearchLabel);
        let input = match self.focus(whose) {
            Some(revision) => input.focus(revision),
            None => input,
        };
        Element::from(input)
    }

    fn channel_page<'a>(&'a self, l: &Localizer, theme: Theme) -> Vec<Element<'a, AppMessage>> {
        let is_free = !self.is_waiting && self.made.is_none();
        let create = act(
            l.tr(Key::ChannelCreate),
            ButtonStyle::Primary,
            is_free.then_some(Message::CreateChannel),
        );
        let parts = [
            Some(quiet(l.tr(Key::ChannelName), theme)),
            Some(self.input(
                l,
                Key::ChannelName,
                &self.name,
                Message::Name,
                Message::CreateChannel,
            )),
            self.outcome(l, theme),
            Some(quiet(l.tr(Key::ChannelNewHint), theme).key("hint")),
            Some(Element::from(create).key("create")),
        ];
        let form = column(parts.into_iter().flatten())
            .spacing(space::SM)
            .width(Length::Fill);
        vec![Element::from(container(form).max_width(FORM_WIDTH)).key("form")]
    }

    fn people_page<'a>(&'a self, l: &'a Localizer, theme: Theme) -> Vec<Element<'a, AppMessage>> {
        let can_change = self.may(Permissions::MANAGE_CHANNELS);
        let mut parts = Vec::new();
        if can_change {
            let field = self.input(
                l,
                Key::PersonName,
                &self.person,
                Message::Person,
                Message::AddPerson,
            );
            let add = (!self.is_waiting).then_some(Message::AddPerson);
            let add = beside_field(l.tr(Key::PersonAdd), add);
            let line = row([field, Element::from(add).key("add")])
                .spacing(space::SM)
                .align_items(Alignment::Center);
            parts.push(quiet(l.tr(Key::PersonName), theme).key("label"));
            parts.push(Element::from(line).key("add"));
        }
        parts.extend(self.outcome(l, theme));
        let members = match &self.people.1 {
            List::Here(members) => members,
            List::Loading => {
                parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading"));
                return parts;
            }
            List::Failed => {
                parts.push(failed(l, theme));
                return parts;
            }
        };
        let list = virtual_list(
            members,
            |member| member.user_id,
            move |member| self.person_row(l, theme, member),
        )
        .spacing(space::XS)
        .estimate(type_scale::BODY * 1.5 + 4.0 * space::SM)
        .revision(self.revision)
        .browsable(true)
        .label(l.tr(Key::PeopleList));
        parts.push(Element::from(list).key(("people", self.people.0)));
        parts
    }

    fn person_row<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        member: &'a Member,
    ) -> Element<'a, AppMessage> {
        let id = member.user_id;
        let name = member.name.as_str();
        let is_me = self.is_me(id);
        let outs = self.outs(id);
        let content = if self.asked == Some(id) {
            if is_me {
                let is_last = matches!(&self.people.1, List::Here(members) if members.len() == 1);
                let ask = if is_last {
                    Key::ChannelLeaveLastAsk
                } else {
                    Key::ChannelLeaveAsk
                };
                self.question(l, l.tr(ask), Key::ChannelLeave, Message::RemovePerson(id))
            } else {
                self.out_question(l, member, &outs)
            }
        } else {
            let name_text = text(name).size(type_scale::BODY).width(Length::Fill);
            let remove = if is_me {
                let ask = (!self.is_waiting).then_some(Message::Ask(id));
                let leave = act(l.tr(Key::ChannelLeave), ButtonStyle::Text, ask);
                Some(self.with_keys(leave, Keys::Ask(id)))
            } else {
                self.out_button(l, id, name, &outs)
            };
            let disc = initial::initial(l, theme, name, initial::MEDIUM, false);
            row([disc, name_text.into()].into_iter().chain(remove))
                .spacing(space::SM)
                .align_items(Alignment::Center)
                .into()
        };
        container(content)
            .padding(space::SM)
            .width(Length::Fill)
            .style(card(theme))
            .into()
    }

    fn with_keys<'a>(
        &self,
        button: Button<'a, AppMessage>,
        whose: Keys,
    ) -> Element<'a, AppMessage> {
        let button = match self.keys {
            (keys, revision) if keys == whose => button.focus(revision),
            _ => button,
        };
        Element::from(button)
    }

    /// Asks before something is taken away.
    fn question<'a>(
        &self,
        l: &Localizer,
        question: String,
        verb: Key,
        message: Message,
    ) -> Element<'a, AppMessage> {
        self.ask(l, question, [(verb, message)])
    }

    /// Asks which of these is to be done, if any.
    fn ask<'a>(
        &self,
        l: &Localizer,
        question: String,
        choices: impl IntoIterator<Item = (Key, Message)>,
    ) -> Element<'a, AppMessage> {
        let free = |message| (!self.is_waiting).then_some(message);
        let keep = act(
            l.tr(Key::Cancel),
            ButtonStyle::Secondary,
            free(Message::Keep),
        )
        // It gets the keys, so the question is what a screen reader says next.
        .label(l.tr_args(Key::CancelAsked, &args!(question = question.as_str())));
        let mut buttons: Vec<Element<'a, AppMessage>> = Vec::new();
        let choices: Vec<_> = choices.into_iter().collect();
        for (verb, message) in &choices {
            let style = match verb {
                // None of several is the one to take.
                _ if choices.len() > 1 => ButtonStyle::Secondary,
                Key::BanLift => ButtonStyle::Primary,
                _ => ButtonStyle::Danger,
            };
            let go = act(l.tr(*verb), style, free(message.clone()));
            buttons.push(Element::from(go).key(verb.id()));
        }
        buttons.push(self.with_keys(keep, Keys::Keep).key("keep"));
        // More than two are too wide for a small window, and their words are longer in some
        // languages.
        let buttons: Element<'a, AppMessage> = if buttons.len() > 2 {
            column(buttons).spacing(space::XS).into()
        } else {
            row(buttons).spacing(space::SM).into()
        };
        Element::from(
            column([text(question).into(), buttons])
                .spacing(space::SM)
                .width(Length::Fill),
        )
        .key("question")
    }

    fn invites_page<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        place: Place<'a>,
    ) -> Vec<Element<'a, AppMessage>> {
        let mut parts = vec![quiet(l.tr(Key::InvitesHint), theme).key("about")];
        parts.extend(self.outcome(l, theme));
        parts.push(match &self.code {
            Some(code) => self.made_invite(l, theme, code).key("made"),
            None => self.new_invite(l, theme, place).key("form"),
        });
        parts.push(horizontal_rule().into());
        let open = text(l.tr(Key::InvitesOpen))
            .size(type_scale::BODY)
            .heading(2)
            .weight(Weight::Semibold);
        parts.push(open.into());
        match &self.invites {
            List::Loading => parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading")),
            List::Failed => parts.push(failed(l, theme)),
            List::Here(invites) if invites.is_empty() => {
                parts.push(quiet(l.tr(Key::InvitesNone), theme).key("none"));
            }
            List::Here(invites) if invites.len() <= MOST_INVITES_AT_ONCE => {
                let invites = invites.iter().map(|invite| {
                    let row = self.invite_row(l, theme, place, invite);
                    row.key(invite.id)
                });
                let invites = column(invites).spacing(space::XS).width(Length::Fill);
                parts.push(Element::from(invites).key("list"));
            }
            List::Here(invites) => {
                let list = virtual_list(
                    invites,
                    |invite| invite.id,
                    move |invite| self.invite_row(l, theme, place, invite),
                )
                .spacing(space::XS)
                .estimate(moderation::two_lines() + type_scale::BODY * 1.5 + 3.0 * space::SM)
                .revision(self.revision)
                .browsable(true)
                .label(l.tr(Key::InvitesOpen));
                parts.push(Element::from(list).key("long-list"));
            }
        }
        parts
    }

    fn new_invite<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        place: Place<'a>,
    ) -> Element<'a, AppMessage> {
        let choice = |key, of: &'static [u32], now, message: fn(u32) -> Message| {
            let list = pick_list(of, Some(now), move |number| manage(message(number)))
                .label(l.tr(key))
                .padding(space::SM);
            [quiet(l.tr(key), theme), list.into()]
        };
        let mut form = Vec::new();
        form.extend(choice(
            Key::InviteAccounts,
            &ACCOUNTS,
            self.accounts,
            Message::Accounts,
        ));
        form.extend(choice(Key::InviteDays, &DAYS, self.days, Message::Days));
        if !place.channels.is_empty() {
            form.push(quiet(l.tr(Key::InviteChannels), theme));
        }
        for channel in place.channels {
            let is_chosen = self.into.contains(&channel.id);
            let choose = checkbox(format!("#{}", channel.name), is_chosen)
                .on_toggle_maybe(Some(manage(Message::Into(channel.id))));
            form.push(Element::from(choose).key(channel.id));
        }
        let is_any = place.channels.iter().any(|c| self.into.contains(&c.id));
        if !is_any {
            form.push(quiet(l.tr(Key::InviteNoChannel), theme).key("no-channel"));
        }
        let create = act(
            l.tr(Key::InviteCreate),
            ButtonStyle::Primary,
            (!self.is_waiting).then_some(Message::CreateInvite),
        );
        form.push(self.with_keys(create, Keys::Invite).key("create"));
        let form = column(form).spacing(space::SM).width(Length::Fill);
        container(form).max_width(FORM_WIDTH).into()
    }

    /// The invite that was just made.
    fn made_invite<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        code: &'a Secret,
    ) -> Element<'a, AppMessage> {
        let part = |name, value: &'a str, what, label| {
            let copy = act(
                l.tr(Key::Copy),
                ButtonStyle::Secondary,
                Some(Message::Copy(what)),
            );
            let line = row([
                text(value).width(Length::Fill).into(),
                copy.label(l.tr(label)).into(),
            ])
            .spacing(space::SM)
            .align_items(Alignment::Center);
            [quiet(l.tr(name), theme), line.into()]
        };
        let hide = act(
            l.tr(Key::InviteDone),
            ButtonStyle::Primary,
            Some(Message::Hide),
        );
        let mut parts = vec![text(l.tr(Key::InviteMade)).into()];
        parts.extend(part(
            Key::ServerAddress,
            &self.server,
            Copied::Address,
            Key::CopyAddress,
        ));
        parts.extend(part(
            Key::InviteCode,
            code.text(),
            Copied::Code,
            Key::CopyCode,
        ));
        parts.push(self.with_keys(hide, Keys::Invite).key("hide"));
        container(column(parts).spacing(space::SM).width(Length::Fill))
            .padding(space::MD)
            .width(Length::Fill)
            .style(card(theme))
            .whole(true)
            .into()
    }

    fn invite_row<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        place: Place<'_>,
        invite: &'a Invite,
    ) -> Element<'a, AppMessage> {
        let into = channels_of(l, place, invite);
        let mut lines = vec![text(into.clone()).size(type_scale::BODY).into()];
        if let Some(time) = local_time(invite.until_ms)
            && let Some(date) = l.format_date(time.year, time.month, time.day)
        {
            let count = i64::from(invite.accounts_left);
            let shown = l.format_integer(count);
            let left = args!(count = count, countText = shown, date = date.as_str());
            lines.push(quiet(l.tr_args(Key::InviteLeft, &left), theme));
        }
        let own = self.me.as_ref().map(|me| me.name.as_str());
        if invite.made_by.is_empty() {
            lines.push(quiet(l.tr(Key::InviteByOperator), theme));
        } else if own != Some(invite.made_by.as_str()) {
            let by = args!(name = invite.made_by.as_str());
            lines.push(quiet(l.tr_args(Key::InviteBy, &by), theme));
        }
        if !invite.holds {
            let not = text(l.tr(Key::InviteHoldsNot))
                .size(type_scale::CAPTION)
                .color(theme.danger);
            lines.push(not.into());
        }
        if self.asked == Some(invite.id) {
            lines.push(self.question(
                l,
                l.tr(Key::InviteRemoveAsk),
                Key::InviteRemove,
                Message::RemoveInvite(invite.id),
            ));
        }
        let mut lines = vec![in_line(lines)];
        if self.asked != Some(invite.id) {
            let ask = (!self.is_waiting).then_some(Message::Ask(invite.id));
            let label = l.tr_args(Key::InviteRemoveLabel, &args!(invite = into.as_str()));
            let remove = act(l.tr(Key::InviteRemove), ButtonStyle::Text, ask).label(label);
            lines.push(
                self.with_keys(remove, Keys::Ask(invite.id))
                    .key("take-back"),
            );
        }
        container(column(lines).spacing(space::XS).width(Length::Fill))
            .padding(space::SM)
            .width(Length::Fill)
            .style(card(theme))
            .into()
    }
}

/// The channels that an invite leads into, by the names that the user knows.
fn channels_of(l: &Localizer, place: Place<'_>, invite: &Invite) -> String {
    let known = place
        .channels
        .iter()
        .filter(|channel| invite.channels.iter().any(|into| into.id == channel.id));
    let mut names: Vec<String> = known.map(|channel| format!("#{}", channel.name)).collect();
    let others = invite.channels.len().saturating_sub(names.len());
    if others > 0 {
        let count = i64::try_from(others).unwrap_or(i64::MAX);
        let shown = l.format_integer(count);
        let others = args!(count = count, countText = shown);
        names.push(l.tr_args(Key::InviteMoreChannels, &others));
    }
    if names.is_empty() {
        return l.tr(Key::InviteIntoNone);
    }
    names.join(", ")
}

/// As the server takes it: one line, without spaces around it.
fn line(typed: &Content) -> String {
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    let name: String = typed.text().chars().map(plain).collect();
    name.trim().to_owned()
}

pub(super) fn manage(message: Message) -> AppMessage {
    AppMessage::Conversation(conversation::Message::Manage(message))
}

/// The button that goes with a field, as tall as that is.
fn beside_field<'a>(said: String, message: Option<Message>) -> Button<'a, AppMessage> {
    act(said, ButtonStyle::Primary, message).padding(space::MD)
}

/// The text in a card, in line with the words of the buttons below it, which have no edge.
fn in_line<'a>(lines: Vec<Element<'a, AppMessage>>) -> Element<'a, AppMessage> {
    let lines = column(lines).spacing(space::XS).width(Length::Fill);
    container(lines)
        .padding(Padding::symmetric(0.0, space::SM))
        .width(Length::Fill)
        .into()
}

/// A button, or one that does nothing now.
fn act<'a>(said: String, style: ButtonStyle, message: Option<Message>) -> Button<'a, AppMessage> {
    let beside = if style == ButtonStyle::Text {
        space::SM
    } else {
        space::MD
    };
    button(text(said))
        .style(style)
        .on_press_maybe(message.map(manage))
        .padding(Padding::symmetric(space::SM, beside))
}

fn quiet<'a>(said: String, theme: Theme) -> Element<'a, AppMessage> {
    text(said)
        .size(type_scale::CAPTION)
        .color(theme.text_muted)
        .into()
}

fn card(theme: Theme) -> ContainerStyle {
    ContainerStyle {
        background: Some(theme.surface),
        radius: radius::SM,
        ..ContainerStyle::default()
    }
}

/// In place of a list that did not come.
fn failed<'a>(l: &Localizer, theme: Theme) -> Element<'a, AppMessage> {
    let again = act(
        l.tr(Key::TryAgain),
        ButtonStyle::Secondary,
        Some(Message::Reload),
    );
    let parts = column([
        text(l.tr(Key::ListFailed)).color(theme.danger).into(),
        again.into(),
    ])
    .spacing(space::SM);
    Element::from(parts).key("failed")
}

impl Pages {
    fn said(&self, l: &Localizer, outcome: &Outcome) -> String {
        let named = |key, name: &str| l.tr_args(key, &args!(name = name));
        let both =
            |key, name: &str, channel: &str| l.tr_args(key, &args!(name = name, channel = channel));
        l.tr(match outcome {
            Outcome::Made(channel) => {
                return l.tr_args(Key::ChannelMade, &args!(channel = channel.as_str()));
            }
            Outcome::Given(name, role) => {
                let of = args!(name = name.as_str(), role = role.as_str());
                return l.tr_args(Key::RoleGiven, &of);
            }
            Outcome::Taken(name, role) => {
                let of = args!(name = name.as_str(), role = role.as_str());
                return l.tr_args(Key::RoleTaken, &of);
            }
            Outcome::RoleSaved => Key::RoleSaved,
            Outcome::RoleRemoved => Key::RoleRemoved,
            Outcome::RoleName => Key::RoleNameWrong,
            Outcome::OutOfServer(name) => return named(Key::PersonOutOfServerDone, name),
            Outcome::Banned(name) => return named(Key::PersonBanned, name),
            Outcome::LetBack(name) => return named(Key::BanLifted, name),
            Outcome::MessageDeleted => Key::MessageDeleted,
            Outcome::KeyMade => Key::SecondStepKeyHint,
            Outcome::StepOn if self.page == Page::SecondStep => Key::SecondStepCodesHint,
            Outcome::StepOn => Key::SecondStepCodesReady,
            Outcome::StepOff => Key::SecondStepOff,
            Outcome::NoPassword => Key::PasswordMissing,
            Outcome::NoCode => Key::CodeMissing,
            Outcome::NewPassword(why) => return password::is_wrong_with_it(l, *why),
            Outcome::PasswordChanged => Key::PasswordChanged,
            Outcome::PasswordNotChanged => Key::PasswordNotChanged,
            Outcome::Search(QueryError::Empty) => Key::SearchNoWord,
            Outcome::Search(QueryError::TooLong) => Key::SearchTooLong,
            Outcome::Added(name, channel) => return both(Key::PersonAdded, name, channel),
            Outcome::Removed(name, channel) => return both(Key::PersonRemoved, name, channel),
            Outcome::Invited if self.page == Page::Invites => Key::InviteMade,
            Outcome::Invited => Key::InviteReady,
            Outcome::TakenBack => Key::InviteRemoved,
            Outcome::Copied => Key::Copied,
            Outcome::NotCopied => Key::NotCopied,
            Outcome::ChannelName => Key::ChannelNameWrong,
            Outcome::Not(what, why) => match (why, what) {
                (
                    Unmanaged::NoSuchUser,
                    Manage::AddMember { name, .. } | Manage::GiveRole { name, .. },
                ) => {
                    return named(Key::PersonUnknown, name);
                }
                (Unmanaged::NotAllowed, Manage::RemoveMember { name, .. }) => {
                    return named(Key::PersonNotAllowed, name);
                }
                (
                    Unmanaged::NotAllowed,
                    Manage::RemoveUser { name, .. } | Manage::Ban { name, .. },
                ) => {
                    return named(Key::PersonServerNotAllowed, name);
                }
                (Unmanaged::NotAllowed, Manage::DeleteMessage { .. }) => {
                    Key::MessageDeleteNotAllowed
                }
                (Unmanaged::NotAllowed, Manage::React { .. }) => Key::ReactionNotAllowed,
                // Elsewhere it would seem to be about what is done there.
                (_, Manage::React { .. }) if self.page != Page::Messages => Key::ReactionUncertain,
                (Unmanaged::NotAllowed, Manage::CreateInvite { .. }) => Key::InviteNotAllowed,
                (Unmanaged::NotAllowed, Manage::RemoveInvite(_)) => Key::InviteGone,
                (Unmanaged::NotAllowed, Manage::GiveRole { .. }) => Key::RoleGiveNotAllowed,
                (Unmanaged::NotAllowed, Manage::TakeRole { .. }) => Key::RoleTakeNotAllowed,
                (Unmanaged::NotAllowed, Manage::ChangeRole { .. } | Manage::RemoveRole(_)) => {
                    Key::RoleGone
                }
                (
                    Unmanaged::NotAllowed,
                    Manage::NewAuthenticator(_) | Manage::RemoveAuthenticator { .. },
                ) => Key::SecondStepPasswordWrong,
                (Unmanaged::NotAllowed, Manage::ChangePassword { .. }) => Key::PasswordOldWrong,
                (Unmanaged::NotAllowed, Manage::ConfirmAuthenticator(_)) => Key::SecondStepKeyGone,
                // As if it were a channel of others: this is also what servers say that cannot do it.
                (Unmanaged::NotAllowed, Manage::Search { .. }) => Key::SearchNotAllowed,
                (Unmanaged::NotAllowed, _) => Key::ManageNotAllowed,
                (Unmanaged::CodeNeeded, _) => Key::ErrorCodeNeeded,
                (Unmanaged::CodeWrong, _) => Key::ErrorCodeWrong,
                (Unmanaged::CodesPaused, _) => Key::ErrorCodesPaused,
                (Unmanaged::HasAuthenticator, _) => Key::SecondStepIsOn,
                (Unmanaged::MayBeDone, Manage::ConfirmAuthenticator(_)) => Key::SecondStepMayBeOn,
                (Unmanaged::MayBeDone, Manage::ChangePassword { .. }) => Key::PasswordMayBeChanged,
                (Unmanaged::NameTaken, _) => Key::RoleNameTaken,
                (Unmanaged::TooMany, Manage::CreateRole { .. }) => Key::RolesTooMany,
                (Unmanaged::TooMany, Manage::CreateInvite { .. }) => Key::InvitesTooMany,
                (Unmanaged::TooMany, _) => Key::ChannelsTooMany,
                (Unmanaged::TooFast, _) => Key::ManageTooFast,
                // Nothing was to be changed.
                (_, Manage::Record(_) | Manage::Search { .. }) => Key::ListFailed,
                (Unmanaged::Unreachable, _) => Key::ManageUnreachable,
                (Unmanaged::MayBeDone, _) => Key::ManageMayBeDone,
                (Unmanaged::NoSuchUser | Unmanaged::Failed, _) => Key::ManageFailed,
            },
        })
    }
}
