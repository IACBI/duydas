### Roles in the app: who has them, and making them. Only what the user may do is offered.

# Button below the list of channels for those who may give roles, and the heading of its page.
roles-heading = Roles
# Below that heading.
roles-hint = Roles decide what people can do on this server. Who is in which channel does not depend on them.
# Button on the pages about one role, which brings the list of roles back.
roles-back = Back to the roles
# In place of the name of the role that everyone has.
role-everyone = Everyone
# How many people have a role.
# Variables:
#   $count (Number) - how many; use only for choosing the plural form
#   $countText (String) - the same number formatted for display, e.g. "1,234"
role-users =
    { $count ->
        [one] { $countText } person
       *[other] { $countText } people
    }

# What a role allows. They stand one below the other next to boxes to check, and in a list with
# dots between them.
permission-send-messages = Write messages
permission-attach-files = Send files
permission-connect = Join calls
permission-speak = Speak in calls
permission-manage-messages = Delete what others wrote
permission-manage-channels = Create channels, add people to them and remove people
permission-create-invites = Invite people to the server
permission-manage-roles = Give and take roles
permission-kick-members = Remove people from the server
permission-ban-members = Ban people and lift bans
permission-administrator = Administrator: everything
# In that list, for what this version of the app does not know.
permission-others = others that this app does not know
# In place of the list.
permission-none = Gives no permissions

# Buttons next to each role, and what a screen reader calls them. Each has to begin with the same
# words as its button.
role-people = People
# Variables:
#   $role (String) - the name of the role
role-people-label = People with the role { $role }
role-change = Edit
role-change-label = Edit { $role }
role-remove = Delete
role-remove-label = Delete { $role }
# In place of the buttons, after a click on the last one.
role-remove-ask = Delete the role { $role }? People who have it lose the permissions that only this role gives them.
# In place of those buttons, below a role of administrators.
role-operator-only = Only whoever runs the server can assign or change this role.

# Heading of the page with the people who have a role.
# Variables:
#   $role (String) - the name of the role
role-people-heading = People with the role { $role }
# In place of them.
role-people-none = Nobody has this role.
# Button that gives the role to the person whose user name was typed.
role-give = Assign
# Button next to each person, and what a screen reader calls it. Both have to begin with the same
# words.
role-take = Remove
# Variables:
#   $name (String) - their user name
role-take-label = Remove from { $name }
# The same button next to the user themselves.
role-lay-down = Give up role
# In place of that button, after a click on it.
# Variables:
#   $name (String) - their user name
role-take-ask = Remove this role from { $name }?
role-lay-down-ask = Give up this role? Only someone else can give it back to you.

# Button that opens the page for a new role, and the heading of that page.
role-new = New role
# Heading of the page for changing a role.
# Variables:
#   $role (String) - the name of the role
role-change-heading = Edit the role { $role }
# Label of the field for the name of a role.
role-name = Role name
# Above the boxes for what a role allows.
role-allows = Permissions
# Button that makes the new role.
role-create = Create role
# Button that saves the changes to a role.
role-save = Save

# What was done. Also said by screen readers.
# Variables:
#   $name (String) - their user name
#   $role (String) - the name of the role
role-given = { $name } has the role { $role } now.
role-taken = { $name } does not have the role { $role } any more.
role-removed = The role was deleted.
role-saved = Saved.
# When something was not done, and why.
role-name-wrong = A role's name has 1 to 100 characters, and no invisible ones that change the direction of the text.
role-name-taken = There is already a role with this name.
# When a role was not changed or deleted.
role-gone = This role is not there any more, or you may not change it.
role-give-not-allowed = You can't give them this role. Even with it, they would have to be able to do less than you. Or the role is not there any more.
role-take-not-allowed = You can't take this role from them. That only works with people who may do less than you. Or the role is not there any more.
roles-too-many = There can't be any more roles.
