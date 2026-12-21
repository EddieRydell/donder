# Only interact with a Save As window owned by the dedicated test executable.
param([int]$AppProcess, [string]$Destination)
$ErrorActionPreference = "Stop"
$testRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "../../../target/rebuild/desktop-"))
$full = [IO.Path]::GetFullPath($Destination)
if (-not $full.StartsWith($testRoot) -or (Test-Path -LiteralPath $full)) {throw "Expected a new test file"}
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$element = [System.Windows.Automation.AutomationElement]
$children = [System.Windows.Automation.TreeScope]::Children
$descendants = [System.Windows.Automation.TreeScope]::Descendants
function Find-DialogControl($Parent, [string]$Identifier, $Type) {
    $property = [System.Windows.Automation.PropertyCondition]::new($element::AutomationIdProperty, $Identifier)
    $kind = [System.Windows.Automation.PropertyCondition]::new($element::ClassNameProperty, $Type)
    $Parent.FindFirst($descendants, [System.Windows.Automation.AndCondition]::new($property, $kind))
}
$owned = [System.Windows.Automation.PropertyCondition]::new($element::ProcessIdProperty, $AppProcess)
if ((Get-Process -Id $AppProcess).ProcessName -ne 'donder-desktop') {throw 'Expected the test application'}
# The shell file chooser exposes its legacy Edit and Button HWNDs as panes.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SaveControls {
    [DllImport("user32.dll", EntryPoint = "SendMessageW", CharSet = CharSet.Unicode)]
    private static extern IntPtr SendMessage(IntPtr hwnd, uint message, IntPtr wParam, string text);
    [DllImport("user32.dll")]
    private static extern bool PostMessageW(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);
    public static bool Save(IntPtr field, IntPtr button, string path) {
        return SendMessage(field, 0x000C, IntPtr.Zero, path) != IntPtr.Zero
            && PostMessageW(button, 0x00F5, IntPtr.Zero, IntPtr.Zero);
    }
}
'@
$limit = (Get-Date).AddSeconds(12)
while ((Get-Date) -lt $limit) {
    foreach ($window in $element::RootElement.FindAll($children,$owned)) {
        if ($window.Current.ClassName -ne '#32770') { continue }
        $nameBox = Find-DialogControl $window '1001' 'Edit'
        $save = Find-DialogControl $window '1' 'Button'
        if ($null -eq $nameBox -or $null -eq $save) {continue}
        if (-not [SaveControls]::Save($nameBox.Current.NativeWindowHandle,$save.Current.NativeWindowHandle,$full)) { throw "Cannot select test destination" }
        exit 0
    }
    Start-Sleep -Milliseconds 100
}
throw "Save dialog did not appear for the test process"
