# Drives the running app as a screen reader does, through UI Automation, and fails on the first
# thing it does not find. Run by tests/start.rs on Windows.
param([Parameter(Mandatory)][int]$ProcessId, [Parameter(Mandatory)][string]$Server)
$ErrorActionPreference = 'Stop'
# Otherwise an error says nothing about where it was.
trap { [Console]::Error.WriteLine($_.ToString() + "`n" + $_.ScriptStackTrace); exit 1 }
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$C = [System.Windows.Automation.ControlType]
$P = [System.Windows.Automation.PropertyCondition]

function Check($what, $ok) { if (-not $ok) { throw "screen reader: $what" } }
function Settle { Start-Sleep -Milliseconds 300 }
# For what the app does after an action: a busy machine takes its time. What was just found may be gone
# when it is asked for its name, which is an error and only means that it is not yet so.
function Await($what, [scriptblock]$ok) {
  $until = (Get-Date).AddSeconds(10)
  while ($true) {
    $last = ''
    try { if (& $ok) { return } } catch { $last = ": $_" }
    Check "$what$last" ((Get-Date) -lt $until)
    Start-Sleep -Milliseconds 50
  }
}

$process = Get-Process -Id $ProcessId
for ($i = 0; $i -lt 100 -and $process.MainWindowHandle -eq 0; $i++) { Start-Sleep -Milliseconds 100; $process.Refresh() }
$window = $A::FromHandle($process.MainWindowHandle)
$all = [System.Windows.Automation.TreeScope]::Descendants
function All($scope, $type) { @($scope.FindAll($all, (New-Object $P($A::ControlTypeProperty, $type)))) }
function One($type) { $found = All $window $type; Check "one $($type.ProgrammaticName)" ($found.Count -ge 1); $found[0] }
function Pattern($element, $pattern) { $element.GetCurrentPattern($pattern::Pattern) }
function Same($a, $b) { [System.Windows.Automation.Automation]::Compare($a, $b) }

# The form for signing in: its fields, and the buttons that show the password, sign in, and go to
# the other form.
Await 'the form' { (All $window $C::Edit).Count -eq 3 }
$fields = All $window $C::Edit
$buttons = All $window $C::Button
Check 'three buttons in the form' ($buttons.Count -eq 3)
foreach ($e in $fields + $buttons) { Check 'a name in the form' ($e.Current.Name.Length -gt 0) }
Check 'only the last field for a secret' `
  (-not $fields[0].Current.IsPassword -and -not $fields[1].Current.IsPassword -and $fields[2].Current.IsPassword)
$password = 'correct horse battery'
$typed = @($Server, 'ada', $password)
for ($i = 0; $i -lt 3; $i++) {
  (Pattern $fields[$i] ([System.Windows.Automation.ValuePattern])).SetValue($typed[$i])
}
Await 'the address written' {
  (Pattern $fields[0] ([System.Windows.Automation.ValuePattern])).Current.Value -ceq $Server
}
$told = try { (Pattern $fields[2] ([System.Windows.Automation.TextPattern])).DocumentRange.GetText(-1) } catch { '' }
Check 'the password not told' (-not $told.Contains($password))
(Pattern $buttons[1] ([System.Windows.Automation.InvokePattern])).Invoke()
# The names of the messages that are there now, the oldest first.
function Messages {
  $lists = All $window $C::List
  if ($lists.Count -eq 1) { All $lists[0] $C::ListItem | ForEach-Object { $_.Current.Name } }
}
function Ends($with) { $last = @(Messages)[-1]; $null -ne $last -and $last.EndsWith($with) }
Await 'the first channel, at its end' { Ends 'genel 60' }
Check 'the author with the message' (@(Messages)[-1].StartsWith('bora'))

function Press($button) { (Pattern $button ([System.Windows.Automation.InvokePattern])).Invoke() }
Await 'nine buttons beside the messages: two channels, six pages, and the settings' {
  (All $window $C::Button).Count -gt 11
}
$genel, $oyun, $search, $newChannel, $invites, $roles, $bans, $record, $settings = All $window $C::Button | Select-Object -First 9
Check 'the channels by name' ($genel.Current.Name -ceq '#genel' -and $oyun.Current.Name -ceq '#oyun')
(Pattern $oyun ([System.Windows.Automation.InvokePattern])).Invoke()
Await 'the other channel' { Ends 'oyun 1' }
# What is on the page, without what is beside it: that ends with the button for the settings.
function Here {
  $buttons = All $window $C::Button
  for ($i = 0; $i -lt $buttons.Count; $i++) {
    if (Same $buttons[$i] $settings) { return @($buttons | Select-Object -Skip ($i + 1)) }
  }
}
# The buttons for the call that the user is in, between those for the pages and the one for the settings.
function OwnCall {
  $buttons = All $window $C::Button
  $from = $to = -1
  for ($i = 0; $i -lt $buttons.Count; $i++) {
    if (Same $buttons[$i] $record) { $from = $i + 1 }
    if (Same $buttons[$i] $settings) { $to = $i }
  }
  if ($from -gt 0 -and $to -gt $from) { $buttons[$from..($to - 1)] }
}
# The call of the channel, the people in it, to answer the message, react to it and delete it, and to send.
# The question has two buttons where the one that deletes was.
Await 'the buttons on the message' { @(Here).Count -eq 6 }
Check 'buttons that say to which message' `
  (@(@(Here)[2..4] | Where-Object { $_.Current.Name.Contains('oyun 1') }).Count -eq 3)
Press @(Here)[4]
Await 'the question' { @(Here).Count -eq 7 }
Press @(Here)[4]
Await 'no message' { @(Messages).Count -eq 0 -and @(Here).Count -eq 3 }
# Who is in the call of this channel, one of them muted. The server says that it is full: then there are
# two buttons below the channels, to join again and to close that, and why it is over.
function Said { All $window $C::Text | ForEach-Object { $_.Current.Name } }
Await 'who is in the call' { @(Said) -contains 'bora' -and @(@(Said) -clike 'cem *').Count -eq 1 }
$before = @(Said)
Press @(Here)[0]
# While the app joins there are two buttons too, side by side, which go away with the answer.
Await 'why there is no call' {
  $tops = @(OwnCall | ForEach-Object { $_.Current.BoundingRectangle.Top })
  $tops.Count -eq 2 -and $tops[1] -gt $tops[0] -and @(@(Said) | Where-Object { $before -notcontains $_ }).Count -eq 1
}
Press @(OwnCall)[1]
Await 'nothing of that any more' { @(OwnCall).Count -eq 0 -and @(Here).Count -eq 3 -and @(Said).Count -eq $before.Count }
(Pattern $genel ([System.Windows.Automation.InvokePattern])).Invoke()
Await 'the first channel again' { Ends 'genel 60' }

# A message that is not among the last ones, found by its words. Then a new channel, someone in it, and an
# invite into it and one more. The first button of each page leads back to where it came from.
function Write-Field($text) {
  $field = One $C::Edit
  (Pattern $field ([System.Windows.Automation.ValuePattern])).SetValue($text)
  Await "$text written" { (Pattern $field ([System.Windows.Automation.ValuePattern])).Current.Value -ceq $text }
}
Press $search
Await 'the page for a search' {
  @(Here).Count -eq 2 -and (All $window $C::CheckBox).Count -eq 1 -and (All $window $C::List).Count -eq 0
}
Write-Field 'genel 7'
Press @(Here)[1]
Await 'what was found, with who wrote it and where' {
  @(Messages).Count -eq 1 -and @(Messages)[0] -cmatch '(?s)^bora.*#genel.*genel 7$'
}
Check 'a button that says what it shows' (@(Here)[2].Current.Name.Contains('genel 7'))
Press @(Here)[2]
Await 'the message among those around it' {
  $now = @(Messages)
  $now.Count -gt 2 -and @($now | Where-Object { $_.EndsWith('genel 8') }).Count -eq 1 -and
    @($now | Where-Object { $_.EndsWith('genel 7') }).Count -eq 1
}
Check 'the ways back and into the channel' `
  (@(Here).Count -eq 3 -and @(Here)[2].Current.Name.Contains('#genel'))
Press @(Here)[0]
Await 'what was found, once more' { @(Messages).Count -eq 1 -and @(Here).Count -eq 3 }
Check 'what was looked for still there' `
  ((Pattern (One $C::Edit) ([System.Windows.Automation.ValuePattern])).Current.Value -ceq 'genel 7')
Press $newChannel
Await 'the page for a new channel' { @(Here).Count -eq 2 -and (All $window $C::List).Count -eq 0 }
Write-Field 'yeni'
Press @(Here)[1]
Await 'the new channel' { (All $window $C::Button)[2].Current.Name -ceq '#yeni' }
Await 'its messages' { (One $C::Edit).Current.Name.Contains('#yeni') }
Press @(Here)[1]
Await 'the people in it' { @(Messages).Count -eq 1 -and @(Messages)[0].StartsWith('ada') }
Write-Field 'cem'
Press @(Here)[1]
Await 'someone more in it' { @(Messages).Count -eq 2 -and @(Messages)[1].StartsWith('cem') }
$out = (All $window $C::Button)[-1].Current.Name
Check 'a button that says whom it takes out' ($out.Contains('cem'))
Press $invites
Await 'the page of invites' { (All $window $C::CheckBox).Count -eq 3 }
$boxes = All $window $C::CheckBox
function IsOn($box) { (Pattern $box ([System.Windows.Automation.TogglePattern])).Current.ToggleState -eq 'On' }
Check 'the channel that was shown chosen' ((IsOn $boxes[2]) -and -not (IsOn $boxes[0]) -and -not (IsOn $boxes[1]))
(Pattern $boxes[0] ([System.Windows.Automation.TogglePattern])).Toggle()
Await 'another channel chosen' { IsOn $boxes[0] }
Press @(Here)[1]
Await 'the code' { @(All $window $C::Text | Where-Object { $_.Current.Name -ceq 'duydas_i_1' }).Count -eq 1 }

# A new role that lets someone invite, and someone who gets it. The buttons of the list are the one
# for the messages, the one for a new role, and those of each role, of which everyone's has one.
Press $roles
Await 'the page of roles' { @(Here).Count -eq 3 -and (All $window $C::CheckBox).Count -eq 0 }
Press @(Here)[1]
Await 'the page for a new role' { (All $window $C::CheckBox).Count -eq 10 }
$role = "kap$([char]0x131)"
Write-Field $role
$boxes = All $window $C::CheckBox
(Pattern $boxes[5] ([System.Windows.Automation.TogglePattern])).Toggle()
Await 'what it allows chosen' { IsOn $boxes[5] }
Press @(Here)[2]
Await 'the new role in the list' { @(Here).Count -eq 6 }
Check 'a button that says whose people it shows' (@(Here)[3].Current.Name.Contains($role))
Press @(Here)[3]
Await 'the page of those who have it' { (All $window $C::Edit).Count -eq 1 -and @(Here).Count -eq 3 }
Write-Field 'cem'
Press @(Here)[2]
Await 'someone who has it' { @(Messages).Count -eq 1 -and @(Messages)[0].StartsWith('cem') }
Press $bans
Await 'the page of who is banned' { (All $window $C::Edit).Count -eq 0 -and @(Here).Count -eq 1 }
Press $record
Await 'what was done' { @(Messages).Count -eq 1 -and @(Messages)[0].Contains('bora') -and @(Messages)[0].Contains('#oyun') }
# The settings have a button for the messages, two for pages about the account, and the one that signs
# out. A second step for signing in: the password, the key for the user's app, and the recovery codes.
Press $settings
Await 'the settings' { (All $window $C::ComboBox).Count -eq 11 -and @(Here).Count -eq 4 }
Press @(Here)[2]
Await 'the field for the password' { (All $window $C::Edit).Count -eq 1 -and (One $C::Edit).Current.IsPassword }
(Pattern (One $C::Edit) ([System.Windows.Automation.ValuePattern])).SetValue($password)
Press @(Here)[1]
Await 'the key' { @(Here).Count -eq 4 -and -not (One $C::Edit).Current.IsPassword }
Write-Field '123456'
Press @(Here)[2]
Await 'the recovery codes' { (All $window $C::Edit).Count -eq 0 -and @(Here).Count -eq 3 }
Press @(Here)[2]
Await 'it is on' { (All $window $C::Edit).Count -eq 2 }
# Another password, which takes a code now. The page has the button for the messages, the one that
# shows the new password, and the one that changes it. Closing a page brings the settings back.
Press @(Here)[0]
Await 'the settings again' { (All $window $C::ComboBox).Count -eq 11 -and @(Here).Count -eq 4 }
Press @(Here)[1]
Await 'the fields for the passwords and a code' { (All $window $C::Edit).Count -eq 3 }
$fields = All $window $C::Edit
Check 'two passwords' ($fields[0].Current.IsPassword -and $fields[1].Current.IsPassword)
$new = 'neun Pferde im Regen'
$typed = $password, $new, '123456'
0..2 | ForEach-Object {
  (Pattern $fields[$_] ([System.Windows.Automation.ValuePattern])).SetValue($typed[$_])
}
Press @(Here)[2]
Await 'the password changed' { (All $window $C::Edit).Count -eq 0 -and @(Here).Count -eq 1 }
Press @(Here)[0]
Await 'the settings after that' { (All $window $C::ComboBox).Count -eq 11 }
Press @(Here)[0]
Await 'the messages again' { (One $C::Edit).Current.Name.Contains('#yeni') }
Press $genel
Await 'the first channel once more' { Ends 'genel 60' }
# An emoji under the last message, which is there until it is pressed again. All that are offered are on
# or off, and so is the one that is there.
function Emoji { @(All $window $C::CheckBox) }
function Turn($box) { (Pattern $box ([System.Windows.Automation.TogglePattern])).Toggle() }
Check 'a button that reacts to it' (@(Here)[-3].Current.Name.Contains('genel 60'))
Press @(Here)[-3]
Await 'the emoji to choose from' { (Emoji).Count -eq 12 }
Check 'none of them on' (@(Emoji | Where-Object { IsOn $_ }).Count -eq 0)
$thumb = (Emoji)[0].Current.Name
Turn (Emoji)[0]
Await 'the emoji under the message' { (Emoji).Count -eq 1 -and (IsOn (Emoji)[0]) }
Check 'how many put it there' ((Emoji)[0].Current.Name -ceq "$thumb 1")
Turn (Emoji)[0]
Await 'no emoji any more' { (Emoji).Count -eq 0 }
# What is written next answers the last message. The button that takes that back is above the composer.
Check 'a button that answers it' (@(Here)[-4].Current.Name.Contains('genel 60'))
Press @(Here)[-4]
Await 'what is answered above the composer' {
  @(Here)[-2].Current.Name.Contains('genel 60') -and @(Here)[-5].Current.Name.Contains('genel 60')
}
$send = @(Here)[-1]

$edit = One $C::Edit
$list = One $C::List
foreach ($e in @($edit, $send, $list)) {
  Check "a name for $($e.Current.ControlType.ProgrammaticName)" ($e.Current.Name.Length -gt 0)
  Check "Duydas elements" ($e.Current.FrameworkId -ceq 'Duydas')
}
$where = $send.Current.BoundingRectangle
$point = New-Object System.Windows.Point(($where.X + $where.Width / 2), ($where.Y + $where.Height / 2))
$hit = $A::FromPoint($point)
# Another window may cover the app's where the test runs; then there is nothing to check.
if ($hit.Current.ProcessId -eq $ProcessId) {
  Check 'the button under its middle' (Same $hit $send)
}

# UI Automation focuses the window first: a node has keyboard focus only while it does.
$edit.SetFocus(); Settle
# Where the test runs, another window may keep the keys, and the app may not take them; then it
# must not claim them either.
$foreground = $A::FocusedElement.Current.ProcessId -eq $ProcessId
if ($foreground) {
  Check 'focus on the composer' (Same $A::FocusedElement $edit)
  Check 'the composer says it has focus' $edit.Current.HasKeyboardFocus
} else {
  Check 'no focus claimed in the background' (-not $edit.Current.HasKeyboardFocus)
}
$message = "Merhaba d$([char]0xFC)nya, $([char]0x65E5)$([char]0x672C)$([char]0x8A9E)"
(Pattern $edit ([System.Windows.Automation.ValuePattern])).SetValue($message)
$text = Pattern $edit ([System.Windows.Automation.TextPattern])
Await 'the text written' { $text.DocumentRange.GetText(-1) -ceq $message }
$word = $text.DocumentRange.Clone()
$Start = [System.Windows.Automation.Text.TextPatternRangeEndpoint]::Start
$word.MoveEndpointByRange([System.Windows.Automation.Text.TextPatternRangeEndpoint]::End, $word, $Start)
$word.ExpandToEnclosingUnit([System.Windows.Automation.Text.TextUnit]::Word)
Check 'the first word' ($word.GetText(-1) -ceq 'Merhaba ')
Check 'a move by a word' ($word.Move([System.Windows.Automation.Text.TextUnit]::Word, 1) -eq 1)
Check 'the second word' ($word.GetText(-1) -ceq "d$([char]0xFC)nya")
Check 'the word on screen' (@($word.GetBoundingRectangles()).Count -eq 1)
$word.Select()
Await 'the word selected' { $text.GetSelection()[0].GetText(-1) -ceq "d$([char]0xFC)nya" }

(Pattern $send ([System.Windows.Automation.InvokePattern])).Invoke()
Await 'the composer emptied' { (Pattern $edit ([System.Windows.Automation.ValuePattern])).Current.Value -ceq '' }
# Until the server has it, a line below it says that it is being sent. One look has to find all of it: the
# row is replaced then.
Await 'the message in the history, with its author and what it answers' {
  @(Messages)[-1] -cmatch "(?s)^ada.*bora.*genel 60.*$([regex]::Escape($message))$"
}
Await 'its own buttons' { @(Here)[-5].Current.Name.Contains('Merhaba') }
$answered = @(Here)[-2]
Press $answered
if ($foreground) { Await 'the message that it answers' { $A::FocusedElement.Current.Name.Contains('genel 60') } }
$item = (All $list $C::ListItem)[-1]
$item.SetFocus()
if ($foreground) { Await 'focus on the message' { Same $A::FocusedElement $item } }
Press @(Here)[-4]
Await 'the emoji for it' { (Emoji).Count -eq 12 }
Turn (Emoji)[0]
Await 'the emoji under it' { (Emoji).Count -eq 1 }

# The microphone, the speakers, when the others hear the user, what notifications show, the language,
# the theme, whether it is light or dark, the animations, and the shape, the color and the movement of the
# logo.
$old = $send.Current.Name, $edit.Current.Name
Press $settings
Await 'eleven lists to choose from' { (All $window $C::ComboBox).Count -eq 11 }
$combos = All $window $C::ComboBox
foreach ($e in $combos) {
  Check 'a name for each list' ($e.Current.Name.Length -gt 0)
  Check 'Duydas lists' ($e.Current.FrameworkId -ceq 'Duydas')
}
$microphone, $speakers, $talk, $notices, $combo, $theme, $brightness, $motion, $shape, $color, $movement = $combos
Check 'a microphone chosen' `
  ((Pattern $microphone ([System.Windows.Automation.ValuePattern])).Current.Value.Length -gt 0)
Check 'how to talk' `
  ((Pattern $talk ([System.Windows.Automation.ValuePattern])).Current.Value.Length -gt 0)
$signOut = @(Here)[-1]
$language = (Pattern $combo ([System.Windows.Automation.ValuePattern])).Current.Value
$label = $signOut.Current.Name
foreach ($e in $theme, $brightness, $motion, $shape, $color, $movement) {
  Check 'how the app and its logo look' ((Pattern $e ([System.Windows.Automation.ValuePattern])).Current.Value.Length -gt 0)
}
$logo = (Pattern $movement ([System.Windows.Automation.ValuePattern])).Current.Value
$shown = (Pattern $notices ([System.Windows.Automation.ValuePattern])).Current.Value
Check 'what notifications show' ($shown.Length -gt 0)
$expand = Pattern $combo ([System.Windows.Automation.ExpandCollapsePattern])
$expand.Expand()
Await 'the menu open' { $expand.Current.ExpandCollapseState -eq 'Expanded' }
$options = All $combo $C::ListItem
Check 'the languages' ($options.Count -ge 3)
$selected = @($options | Where-Object { (Pattern $_ ([System.Windows.Automation.SelectionItemPattern])).Current.IsSelected })
Check 'the language selected' ($selected.Count -eq 1 -and $selected[0].Current.Name -ceq $language)
# Not the pseudo-locale of debug builds, whose name is in brackets.
$other = @($options | Where-Object { $_.Current.Name -cne $language -and -not $_.Current.Name.StartsWith('[') })[0]
$picked = $other.Current.Name
(Pattern $other ([System.Windows.Automation.SelectionItemPattern])).Select()
Await 'the menu closed' { $expand.Current.ExpandCollapseState -eq 'Collapsed' }
Await 'the language changed' { (Pattern $combo ([System.Windows.Automation.ValuePattern])).Current.Value -ceq $picked }
Await 'the button in the new language' { (All $window $C::Button)[-1].Current.Name -cne $label }
Check 'the logo in the new language' `
  ((Pattern $movement ([System.Windows.Automation.ValuePattern])).Current.Value -cne $logo)
Check 'the other list in the new language' `
  ((Pattern $notices ([System.Windows.Automation.ValuePattern])).Current.Value -cne $shown)

# The messages, which were not on the screen when it changed.
Press @(Here)[0]
Await 'the messages in the new language' {
  $field = One $C::Edit
  $field.Current.Name.Contains('#genel') -and $field.Current.Name -cne $old[1]
}
Check 'the button that sends in the new language' (@(Here)[-1].Current.Name -cne $old[0])
Press $settings
Await 'the settings once more' { (All $window $C::ComboBox).Count -eq 11 }
Press @(Here)[-1]
Await 'the form again' { (All $window $C::Edit).Count -eq 3 }
Check 'nothing left in the form' `
  ((Pattern (All $window $C::Edit)[0] ([System.Windows.Automation.ValuePattern])).Current.Value -ceq '')
Check 'the app still running' (-not $process.HasExited)
