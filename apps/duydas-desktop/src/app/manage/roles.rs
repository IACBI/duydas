//! The pages about roles: which there are, who has one, and making and changing them. To make,
//! change and remove roles takes an administrator, and roles of administrators are for whoever runs
//! the server.

use duydas_core::permissions::Permissions;
use duydas_core::{check_role_name, check_user_name};
use duydas_i18n::{Key, Localizer, args};
use duydas_proto::requests::{Member, Role};
use duydas_toolkit::editor::{Action, Content};
use duydas_toolkit::widgets::{
    ButtonStyle, checkbox, column, container, horizontal_rule, row, text, virtual_list,
};
use duydas_toolkit::{Alignment, Element, Length, Theme, Weight};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::super::initial;
use super::{
    FORM_WIDTH, Keys, List, Message, Outcome, Page, Pages, act, beside_field, card, failed,
    in_line, line, quiet,
};
use crate::backend::{Command, Manage, Managed, Unmanaged};

/// The form for a new role.
const NEW: Page = Page::RoleForm(None);

/// What a role can be made to allow, as the user reads it. The server has no use for the others yet.
const GRANTS: [(Permissions, Key); 10] = [
    (Permissions::SEND_MESSAGES, Key::PermissionSendMessages),
    (Permissions::ATTACH_FILES, Key::PermissionAttachFiles),
    (Permissions::CONNECT, Key::PermissionConnect),
    (Permissions::SPEAK, Key::PermissionSpeak),
    (Permissions::MANAGE_MESSAGES, Key::PermissionManageMessages),
    (Permissions::CREATE_INVITES, Key::PermissionCreateInvites),
    (Permissions::MANAGE_CHANNELS, Key::PermissionManageChannels),
    (Permissions::MANAGE_ROLES, Key::PermissionManageRoles),
    (Permissions::KICK_MEMBERS, Key::PermissionKickMembers),
    (Permissions::BAN_MEMBERS, Key::PermissionBanMembers),
];

#[derive(Debug, Clone)]
pub(crate) enum RoleMessage {
    Name(Action),
    /// Has the role allow this, or not any more.
    Allow(Permissions),
    /// Makes the role on the page, or changes it.
    Save,
    Person(Action),
    Give,
    Take(u64),
    Remove(u64),
}

/// What the pages about roles show.
pub(super) struct Roles {
    all: List<Role>,
    /// The list is on its way.
    is_asked: bool,
    /// The user wanted to save before it was there, and has not been told that this has to wait.
    pub(super) is_wait_untold: bool,
    /// The one that the page is about, whatever becomes of the list.
    opened: Option<Role>,
    name: Content,
    allows: Permissions,
    person: Content,
    /// What the role is called that is being given or taken.
    changing: String,
    /// Those who have this role.
    people: (Option<u64>, List<Member>),
}

impl Roles {
    pub(super) fn new() -> Self {
        Self {
            all: List::Loading,
            is_asked: false,
            is_wait_untold: false,
            opened: None,
            name: Content::new(),
            allows: Permissions::empty(),
            person: Content::new(),
            changing: String::new(),
            people: (None, List::Loading),
        }
    }

    fn role(&self, id: u64) -> Option<&Role> {
        let opened = self.opened.as_ref().filter(|role| role.id == id);
        opened.or_else(|| self.listed(id))
    }

    fn listed(&self, id: u64) -> Option<&Role> {
        match &self.all {
            List::Here(roles) => roles.iter().find(|role| role.id == id),
            List::Loading | List::Failed => None,
        }
    }

    /// The list came while a page about one of its roles is open. In the form, what the user changed
    /// stays, and the rest is as it is now: saving must not bring back what is not there any more.
    fn refresh(&mut self) {
        let id = self.opened.as_ref().map(|role| role.id);
        let Some(now) = id.and_then(|id| self.listed(id)).cloned() else {
            return;
        };
        let Some(was) = self.opened.replace(now.clone()) else {
            return;
        };
        let before = Permissions::from_bits_retain(was.permissions);
        let (added, removed) = (self.allows - before, before - self.allows);
        self.allows = (Permissions::from_bits_retain(now.permissions) - removed) | added;
        if line(&self.name) == was.name && now.name != was.name {
            self.name = Content::with_text(&now.name);
        }
    }

    /// Whether the form still has what was saved.
    fn has_saved(&self, name: &str, permissions: Permissions) -> bool {
        self.allows == permissions && line(&self.name) == name
    }

    fn take_out(&mut self, role_id: u64, user_id: u64) {
        if let (of, List::Here(members)) = &mut self.people
            && *of == Some(role_id)
        {
            members.retain(|member| member.user_id != user_id);
        }
    }
}

/// Only whoever runs the server decides who is an administrator.
fn is_for_operator(role: &Role) -> bool {
    Permissions::from_bits_retain(role.permissions).contains(Permissions::ADMINISTRATOR)
}

fn name_of(l: &Localizer, role: &Role) -> String {
    if role.is_everyone {
        l.tr(Key::RoleEveryone)
    } else {
        role.name.clone()
    }
}

fn allowed(l: &Localizer, role: &Role) -> String {
    if is_for_operator(role) {
        return l.tr(Key::PermissionAdministrator);
    }
    let all = Permissions::from_bits_retain(role.permissions);
    let known = GRANTS.iter().filter(|(grant, _)| all.contains(*grant));
    let mut said: Vec<String> = known.map(|(_, key)| l.tr(*key)).collect();
    let others = GRANTS.iter().fold(all, |left, (grant, _)| left - *grant);
    if !others.is_empty() {
        said.push(l.tr(Key::PermissionOthers));
    }
    if said.is_empty() {
        return l.tr(Key::PermissionNone);
    }
    // Some of them have commas of their own.
    said.join(" · ")
}

impl Pages {
    /// Whether the page is only for those with some permission.
    pub(super) fn is_guarded(&self) -> bool {
        matches!(
            self.page,
            Page::Roles | Page::RolePeople(_) | Page::RoleForm(_) | Page::Bans | Page::Record
        )
    }

    /// Whether the user may use the page that is open, if it is one of those.
    pub(super) fn may_see(&self) -> bool {
        self.may(match self.page {
            Page::RoleForm(_) | Page::Record => Permissions::ADMINISTRATOR,
            Page::Bans => Permissions::BAN_MEMBERS,
            _ => Permissions::MANAGE_ROLES,
        })
    }

    /// What the page needs before it is shown.
    pub(super) fn open_roles(&mut self) {
        self.roles.opened = match self.page {
            Page::RolePeople(id) | Page::RoleForm(Some(id)) => self.roles.listed(id).cloned(),
            _ => None,
        };
        match self.page {
            NEW => {
                self.roles.name = Content::new();
                self.roles.allows = Permissions::empty();
            }
            Page::RoleForm(Some(_)) => {
                if let Some(role) = &self.roles.opened {
                    self.roles.name = Content::with_text(&role.name);
                    // What this app does not know stays as it is.
                    self.roles.allows = Permissions::from_bits_retain(role.permissions);
                }
            }
            Page::RolePeople(_) => self.roles.person = Content::new(),
            _ => {}
        }
    }

    pub(super) fn has_field_for_roles(&self) -> bool {
        self.may_see()
            && match self.page {
                NEW => true,
                // Everyone's role is always called the same.
                Page::RoleForm(Some(id)) => {
                    self.roles.role(id).is_some_and(|role| !role.is_everyone)
                }
                Page::RolePeople(id) => self.can_give(id),
                _ => false,
            }
    }

    /// Whether the list on the page has this role, or this person.
    pub(super) fn has_in_roles(&self, id: u64) -> bool {
        match self.page {
            Page::RolePeople(_) => self.roles.people.1.has(|member| member.user_id == id),
            _ => self.roles.all.has(|role| role.id == id),
        }
    }

    fn can_give(&self, role_id: u64) -> bool {
        let role = self.roles.role(role_id);
        role.is_some_and(|role| !is_for_operator(role) && !role.is_everyone)
    }

    /// Has the list of the page come. The one that is there stays until then.
    pub(super) fn load_roles(&mut self) -> Option<Command> {
        match self.page {
            // What is there may be old, and what is saved is all of the role.
            Page::Roles | Page::RoleForm(Some(_)) => {
                if !matches!(self.roles.all, List::Here(_)) {
                    self.roles.all = List::Loading;
                }
                self.roles.is_asked = true;
                Some(Command::Manage(Manage::Roles))
            }
            Page::RolePeople(id) => {
                let is_here =
                    self.roles.people.0 == Some(id) && matches!(self.roles.people.1, List::Here(_));
                if !is_here {
                    self.roles.people = (Some(id), List::Loading);
                }
                Some(Command::Manage(Manage::RoleMembers(id)))
            }
            _ => None,
        }
    }

    pub(super) fn update_roles(&mut self, message: RoleMessage) -> Option<Command> {
        match message {
            RoleMessage::Name(action) => {
                self.roles.name.perform(action);
                self.keys.0 = Keys::Stay;
            }
            RoleMessage::Allow(grant) => {
                let allows = &mut self.roles.allows;
                if allows.contains(grant) {
                    allows.remove(grant);
                } else {
                    allows.insert(grant);
                }
            }
            RoleMessage::Save => return self.save_role(),
            RoleMessage::Person(action) => {
                self.roles.person.perform(action);
                self.keys.0 = Keys::Stay;
            }
            RoleMessage::Give => {
                let Page::RolePeople(role_id) = self.page else {
                    return None;
                };
                let typed = self.roles.person.text().trim();
                if typed.is_empty() {
                    self.send_keys(Keys::Field);
                    return None;
                }
                let name = typed.to_ascii_lowercase();
                if check_user_name(&name).is_err() {
                    // Nobody can have it, so nobody has to be asked. It may be very long.
                    let name = typed.chars().take(40).collect();
                    let give = Manage::GiveRole { role_id, name };
                    self.tell(Outcome::Not(give, Unmanaged::NoSuchUser));
                    return None;
                }
                self.note_role(role_id);
                return self.change(Manage::GiveRole { role_id, name });
            }
            RoleMessage::Take(user_id) => {
                let (Some(role_id), List::Here(members)) = &self.roles.people else {
                    return None;
                };
                let member = members.iter().find(|member| member.user_id == user_id)?;
                let role_id = *role_id;
                let take = Manage::TakeRole {
                    role_id,
                    user_id,
                    name: member.name.clone(),
                };
                self.note_role(role_id);
                return self.change(take);
            }
            RoleMessage::Remove(id) => return self.change(Manage::RemoveRole(id)),
        }
        None
    }

    /// Its name is told with the outcome, when the user may be on another page.
    fn note_role(&mut self, role_id: u64) {
        if !self.is_waiting {
            let role = self.roles.role(role_id);
            self.roles.changing = role.map(|role| role.name.clone()).unwrap_or_default();
        }
    }

    /// A role is only changed as it is now, or saving would bring back what others have just taken
    /// away.
    fn can_save(&self) -> bool {
        let is_known = !self.roles.is_asked && matches!(self.roles.all, List::Here(_));
        !self.is_waiting && (self.page == NEW || is_known)
    }

    fn save_role(&mut self) -> Option<Command> {
        let Page::RoleForm(id) = self.page else {
            return None;
        };
        if !self.can_save() {
            self.roles.is_wait_untold = self.roles.is_asked;
            return None;
        }
        let permissions = self.roles.allows;
        let role = id.and_then(|id| self.roles.role(id));
        let name = match role {
            Some(role) if role.is_everyone => role.name.clone(),
            _ => line(&self.roles.name),
        };
        // As the server, which takes the name that is there, whatever was allowed before.
        let is_there = role.is_some_and(|role| role.name == name);
        if !is_there && check_role_name(&name).is_err() {
            self.tell(Outcome::RoleName);
            self.send_keys(Keys::Field);
            return None;
        }
        self.change(match id {
            None => Manage::CreateRole { name, permissions },
            Some(role_id) => Manage::ChangeRole {
                role_id,
                name,
                permissions,
            },
        })
    }

    /// Takes a list, if this is one about roles.
    pub(super) fn hear_roles(&mut self, what: &Manage, answer: &mut Result<Managed, Unmanaged>) {
        match (what, answer) {
            (Manage::Roles, answer) => {
                self.roles.all = match answer {
                    Ok(Managed::Roles(roles)) => List::Here(std::mem::take(roles)),
                    _ => List::Failed,
                };
                self.roles.is_asked = false;
                self.roles.refresh();
                let is_shown = matches!(self.page, Page::Roles | Page::RoleForm(Some(_)));
                self.is_failure_untold =
                    is_shown && self.may_see() && matches!(self.roles.all, List::Failed);
            }
            (Manage::RoleMembers(id), answer) if self.roles.people.0 == Some(*id) => {
                self.roles.people.1 = match answer {
                    Ok(Managed::Members(members)) => List::Here(std::mem::take(members)),
                    _ => List::Failed,
                };
                self.revision += 1;
                self.is_failure_untold = self.page == Page::RolePeople(*id)
                    && self.may_see()
                    && matches!(self.roles.people.1, List::Failed);
            }
            _ => {}
        }
    }

    /// Where the keys go if a change to roles did not work.
    pub(super) fn role_not_done(&mut self, what: &Manage, why: Unmanaged) {
        match what {
            Manage::CreateRole { .. } => self.send_keys_on(NEW, Keys::Field),
            Manage::ChangeRole { role_id, .. } => {
                let role = self.roles.role(*role_id);
                let has_field = role.is_none_or(|role| !role.is_everyone);
                // The list comes anew then, and nothing can be saved until it is there.
                let waits = matches!(why, Unmanaged::MayBeDone | Unmanaged::NotAllowed);
                let to = match (has_field, waits) {
                    (true, _) => Keys::Field,
                    (false, true) => Keys::Close,
                    (false, false) => Keys::Save,
                };
                self.send_keys_on(Page::RoleForm(Some(*role_id)), to);
            }
            Manage::GiveRole { role_id, .. } => {
                self.send_keys_on(Page::RolePeople(*role_id), Keys::Field);
            }
            _ => self.close_question(),
        }
    }

    /// The form goes away, unless the user has gone on in it, or to another one.
    fn role_saved(&mut self, form: Page, name: &str, permissions: Permissions) {
        if self.page == form && self.roles.has_saved(name, permissions) {
            self.page = Page::Roles;
            // If they still type, a space opens a new form and closes nothing.
            self.send_keys(Keys::New);
        }
        self.tell(Outcome::RoleSaved);
    }

    pub(super) fn role_done(&mut self, what: Manage) -> Option<Command> {
        match what {
            Manage::CreateRole { name, permissions } => {
                self.role_saved(NEW, &name, permissions);
            }
            Manage::ChangeRole {
                role_id,
                name,
                permissions,
            } => {
                self.role_saved(Page::RoleForm(Some(role_id)), &name, permissions);
                // Until the list comes, or the next form would begin with what it was before.
                let listed = match &mut self.roles.all {
                    List::Here(roles) => roles.iter_mut().find(|role| role.id == role_id),
                    List::Loading | List::Failed => None,
                };
                let opened = self.roles.opened.as_mut();
                let opened = opened.filter(|role| role.id == role_id);
                for role in listed.into_iter().chain(opened) {
                    role.name.clone_from(&name);
                    role.permissions = permissions.bits();
                }
            }
            Manage::RemoveRole(id) => {
                self.asked = None;
                self.send_keys_on(Page::Roles, Keys::Close);
                if let List::Here(roles) = &mut self.roles.all {
                    roles.retain(|role| role.id != id);
                }
                self.tell(Outcome::RoleRemoved);
            }
            Manage::GiveRole { role_id, name } => {
                // Not what was typed since.
                if self.roles.person.text().trim().to_ascii_lowercase() == name {
                    self.roles.person = Content::new();
                }
                self.send_keys_on(Page::RolePeople(role_id), Keys::Field);
                self.tell(Outcome::Given(name, self.roles.changing.clone()));
            }
            Manage::TakeRole {
                role_id,
                user_id,
                name,
            } => {
                self.asked = None;
                // Their own may be the one that opens the page.
                let is_own = self.is_me(user_id);
                let to = if is_own { Keys::Close } else { Keys::Field };
                self.send_keys_on(Page::RolePeople(role_id), to);
                self.roles.take_out(role_id, user_id);
                self.revision += 1;
                self.tell(Outcome::Taken(name, self.roles.changing.clone()));
            }
            _ => {}
        }
        self.load_roles()
    }

    pub(super) fn role_title(&self, l: &Localizer) -> String {
        let of = |id: u64, key| {
            let name = self.roles.role(id).map(|role| name_of(l, role));
            let name = name.unwrap_or_default();
            l.tr_args(key, &args!(role = name.as_str()))
        };
        match self.page {
            Page::RolePeople(id) => of(id, Key::RolePeopleHeading),
            Page::RoleForm(Some(id)) => of(id, Key::RoleChangeHeading),
            NEW => l.tr(Key::RoleNew),
            _ => l.tr(Key::RolesHeading),
        }
    }

    pub(super) fn roles_page<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
    ) -> Vec<Element<'a, AppMessage>> {
        let mut parts = Vec::new();
        if !self.may_see() {
            parts.push(quiet(l.tr(Key::ManageNotAllowed), theme).key("not-allowed"));
            return parts;
        }
        match self.page {
            Page::RolePeople(id) => self.role_people(l, theme, id, &mut parts),
            Page::RoleForm(id) => parts.push(self.role_form(l, theme, id)),
            _ => self.role_list(l, theme, &mut parts),
        }
        parts
    }

    fn role_list<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        parts: &mut Vec<Element<'a, AppMessage>>,
    ) {
        parts.push(quiet(l.tr(Key::RolesHint), theme).key("about"));
        parts.extend(self.outcome(l, theme));
        let is_admin = self.may(Permissions::ADMINISTRATOR);
        if is_admin {
            let new = Some(Message::Open(NEW));
            let new = act(l.tr(Key::RoleNew), ButtonStyle::Primary, new);
            parts.push(self.with_keys(new, Keys::New).key("new"));
        }
        parts.push(horizontal_rule().into());
        match &self.roles.all {
            List::Loading => parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading")),
            List::Failed => parts.push(failed(l, theme)),
            List::Here(roles) => {
                let rows = roles
                    .iter()
                    .map(|role| self.role_row(l, theme, role, is_admin).key(role.id));
                let rows = column(rows).spacing(space::XS).width(Length::Fill);
                parts.push(Element::from(rows).key("list"));
            }
        }
    }

    fn role_row<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        role: &'a Role,
        is_admin: bool,
    ) -> Element<'a, AppMessage> {
        let id = role.id;
        let name = name_of(l, role);
        let title = text(name.clone())
            .size(type_scale::BODY)
            .heading(2)
            .weight(Weight::Semibold);
        let mut lines = vec![title.into(), quiet(allowed(l, role), theme)];
        if !role.is_everyone {
            let count = i64::try_from(role.users).unwrap_or(i64::MAX);
            let shown = l.format_integer(count);
            let users = args!(count = count, countText = shown);
            lines.push(quiet(l.tr_args(Key::RoleUsers, &users), theme));
        }
        if self.asked == Some(id) {
            let ask = l.tr_args(Key::RoleRemoveAsk, &args!(role = name.as_str()));
            let remove = Message::Role(RoleMessage::Remove(id));
            lines.push(self.question(l, ask, Key::RoleRemove, remove));
        }
        if is_for_operator(role) {
            lines.push(quiet(l.tr(Key::RoleOperatorOnly), theme));
        }
        let mut lines = vec![in_line(lines)];
        if self.asked != Some(id) {
            let button = |shown, label, message| {
                let label = l.tr_args(label, &args!(role = name.as_str()));
                act(l.tr(shown), ButtonStyle::Text, message).label(label)
            };
            let people = (!role.is_everyone).then(|| {
                let open = Some(Message::Open(Page::RolePeople(id)));
                Element::from(button(Key::RolePeople, Key::RolePeopleLabel, open)).key("people")
            });
            let can_change = is_admin && !is_for_operator(role);
            let change = can_change.then(|| {
                // The form would begin with what is just being changed.
                let form = Message::Open(Page::RoleForm(Some(id)));
                let open = (!self.is_waiting).then_some(form);
                Element::from(button(Key::RoleChange, Key::RoleChangeLabel, open)).key("change")
            });
            let remove = (can_change && !role.is_everyone).then(|| {
                let ask = (!self.is_waiting).then_some(Message::Ask(id));
                let remove = button(Key::RoleRemove, Key::RoleRemoveLabel, ask);
                self.with_keys(remove, Keys::Ask(id)).key("remove")
            });
            let buttons = [people, change, remove].into_iter().flatten();
            lines.push(row(buttons).spacing(space::SM).into());
        }
        container(column(lines).spacing(space::XS).width(Length::Fill))
            .padding(space::SM)
            .width(Length::Fill)
            .style(card(theme))
            .into()
    }

    fn role_form<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        id: Option<u64>,
    ) -> Element<'a, AppMessage> {
        let mut form = Vec::new();
        let role = id.and_then(|id| self.roles.role(id));
        // Everyone's role is always called the same.
        if !role.is_some_and(|role| role.is_everyone) {
            form.push(quiet(l.tr(Key::RoleName), theme).key("label"));
            form.push(self.input(
                l,
                Key::RoleName,
                &self.roles.name,
                |action| Message::Role(RoleMessage::Name(action)),
                Message::Role(RoleMessage::Save),
            ));
        }
        form.extend(self.outcome(l, theme));
        form.push(quiet(l.tr(Key::RoleAllows), theme).key("allows"));
        let grants = GRANTS.map(|(grant, key)| {
            let is_on = self.roles.allows.contains(grant);
            let allow = Message::Role(RoleMessage::Allow(grant));
            let allow = checkbox(l.tr(key), is_on).on_toggle_maybe(Some(super::manage(allow)));
            Element::from(allow).key(grant.bits())
        });
        form.push(Element::from(column(grants).width(Length::Fill)).key("grants"));
        let verb = if id.is_some() {
            Key::RoleSave
        } else {
            Key::RoleCreate
        };
        if id.is_some() && matches!(self.roles.all, List::Failed) {
            form.push(failed(l, theme));
        }
        let save = self.can_save().then_some(Message::Role(RoleMessage::Save));
        let save = act(l.tr(verb), ButtonStyle::Primary, save);
        form.push(self.with_keys(save, Keys::Save).key("save"));
        // Below, as it is mostly gone at once, and nothing is to move.
        if id.is_some() && self.roles.is_asked {
            form.push(quiet(l.tr(Key::ListLoading), theme).key("loading"));
        }
        let form = column(form).spacing(space::SM).width(Length::Fill);
        Element::from(container(form).max_width(FORM_WIDTH)).key("form")
    }

    fn role_people<'a>(
        &'a self,
        l: &'a Localizer,
        theme: Theme,
        id: u64,
        parts: &mut Vec<Element<'a, AppMessage>>,
    ) {
        let can_give = self.can_give(id);
        if can_give {
            let field = self.input(
                l,
                Key::PersonName,
                &self.roles.person,
                |action| Message::Role(RoleMessage::Person(action)),
                Message::Role(RoleMessage::Give),
            );
            let give = (!self.is_waiting).then_some(Message::Role(RoleMessage::Give));
            let give = beside_field(l.tr(Key::RoleGive), give);
            let line = row([field, Element::from(give).key("give")])
                .spacing(space::SM)
                .align_items(Alignment::Center);
            parts.push(quiet(l.tr(Key::PersonName), theme).key("label"));
            parts.push(Element::from(line).key("give"));
        } else if self.roles.role(id).is_some_and(is_for_operator) {
            parts.push(quiet(l.tr(Key::RoleOperatorOnly), theme).key("operator"));
        }
        parts.extend(self.outcome(l, theme));
        match &self.roles.people.1 {
            List::Loading => parts.push(quiet(l.tr(Key::ListLoading), theme).key("loading")),
            List::Failed => parts.push(failed(l, theme)),
            List::Here(members) if members.is_empty() => {
                parts.push(quiet(l.tr(Key::RolePeopleNone), theme).key("none"));
            }
            List::Here(members) => {
                let list = virtual_list(
                    members,
                    |member| member.user_id,
                    move |member| self.holder_row(l, theme, member, can_give),
                )
                .spacing(space::XS)
                .estimate(type_scale::BODY * 1.5 + 4.0 * space::SM)
                .revision(self.revision)
                .browsable(true)
                .label(self.role_title(l));
                parts.push(Element::from(list).key(("holders", id)));
            }
        }
    }

    /// Someone who has the role.
    fn holder_row<'a>(
        &self,
        l: &Localizer,
        theme: Theme,
        member: &'a Member,
        can_take: bool,
    ) -> Element<'a, AppMessage> {
        let id = member.user_id;
        let name = member.name.as_str();
        let is_me = self.is_me(id);
        let named = |key| l.tr_args(key, &args!(name = name));
        let (verb, label) = if is_me {
            (Key::RoleLayDown, l.tr(Key::RoleLayDown))
        } else {
            (Key::RoleTake, named(Key::RoleTakeLabel))
        };
        let content = if self.asked == Some(id) {
            let ask = if is_me {
                l.tr(Key::RoleLayDownAsk)
            } else {
                named(Key::RoleTakeAsk)
            };
            self.question(l, ask, verb, Message::Role(RoleMessage::Take(id)))
        } else {
            let take = can_take.then(|| {
                let ask = (!self.is_waiting).then_some(Message::Ask(id));
                let take = act(l.tr(verb), ButtonStyle::Text, ask).label(label);
                self.with_keys(take, Keys::Ask(id))
            });
            let disc = initial::initial(l, theme, name, initial::MEDIUM, false);
            let name = text(name).size(type_scale::BODY).width(Length::Fill);
            row([disc, name.into()].into_iter().chain(take))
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
}
