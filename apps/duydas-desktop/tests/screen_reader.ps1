# Drives the running app as a screen reader does, through UI Automation, and fails on the first
# thing it does not find. Run by tests/start.rs on Windows.
param([Parameter(Mandatory)][int]$ProcessId)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$C = [System.Windows.Automation.ControlType]
$P = [System.Windows.Automation.PropertyCondition]

function Check($what, $ok) { if (-not $ok) { throw "screen reader: $what" } }
function Settle { Start-Sleep -Milliseconds 300 }
# For what the app does after an action: a busy machine takes its time.
function Await($what, [scriptblock]$ok) {
  $until = (Get-Date).AddSeconds(10)
  while (-not (& $ok)) {
    Check $what ((Get-Date) -lt $until)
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

$edit = One $C::Edit
$buttons = All $window $C::Button
Check 'one button, to send' ($buttons.Count -eq 1)
$send = $buttons[0]
$combo = One $C::ComboBox
$list = One $C::List
foreach ($e in @($edit, $send, $combo, $list)) {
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
Await 'a message in the history' { (All $list $C::ListItem).Count -ge 1 }
$items = All $list $C::ListItem
Check 'the message in the history' ($items.Count -eq 1 -and $items[0].Current.Name -ceq $message)
$items[0].SetFocus()
if ($foreground) { Await 'focus on the message' { Same $A::FocusedElement $items[0] } }

$language = (Pattern $combo ([System.Windows.Automation.ValuePattern])).Current.Value
$label = $send.Current.Name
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
Await 'the button in the new language' { (One $C::Button).Current.Name -cne $label }
Check 'the app still running' (-not $process.HasExited)
