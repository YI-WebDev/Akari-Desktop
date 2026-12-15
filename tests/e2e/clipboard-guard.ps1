# The original text never leaves this process. The caller supplies only the
# dummy values that its test may have left behind, including an intentional clear.
function Test-RestorableClipboard([type] $Clipboard, [switch] $TestSecret) {
    $data = $Clipboard::GetDataObject()
    if ($null -eq $data) { return $true }
    foreach ($format in $data.GetFormats($false)) {
        if ($TestSecret -and $format -cin 'ExcludeClipboardContentFromMonitorProcessing',
            'CanIncludeInClipboardHistory', 'CanUploadToCloudClipboard') { continue }
        # Restoring as plain text would drop history/sync exclusions and rich data.
        if ($format -cnotin 'Text', 'UnicodeText', 'OEMText', 'Locale', 'System.String') { return $false }
    }
    return $true
}

function Invoke-ClipboardGuard([type] $Clipboard, [scriptblock] $RunTest) {
    if (-not (Test-RestorableClipboard $Clipboard)) {
        throw 'Clipboard E2E requires plain text or an empty clipboard.'
    }
    $saved = $Clipboard::GetText()
    # Windows PowerShell 5.1 returns a JSON array as one object. Do not nest it.
    $expected = & $RunTest
    $current = $Clipboard::GetText()
    if ($expected -cnotcontains $current) { return }
    # A failed check can leave the test's own nonempty, history-excluded dummy.
    if (-not (Test-RestorableClipboard $Clipboard -TestSecret:($current.Length -gt 0))) { return }
    if ($saved.Length -eq 0) {
        $Clipboard::Clear()
    } else {
        $Clipboard::SetText($saved)
    }
}
