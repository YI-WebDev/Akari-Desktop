# Prints how many msedgewebview2.exe processes descend from a process.
# Used by the E2E tests to check "locked and hidden => zero WebViews".
#
# Walks down the parent chain from -ProcessId, so the WebView2 processes of
# other apps (Teams, Outlook, another Akari) are never counted. A child must
# have been created after its parent: Windows reuses process ids, and a
# leftover "parent id" may by now belong to an unrelated process.
#
#   webview-children.ps1 -ProcessId <pid>
param(
  [Parameter(Mandatory = $true)][int]$ProcessId
)

$all = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, CreationDate)
$byParent = @{}
foreach ($p in $all) {
  $key = [int]$p.ParentProcessId
  if (-not $byParent.ContainsKey($key)) { $byParent[$key] = New-Object System.Collections.ArrayList }
  [void]$byParent[$key].Add($p)
}

$rootProcess = $all | Where-Object { $_.ProcessId -eq $ProcessId } | Select-Object -First 1
if (-not $rootProcess) { 0; exit 0 }

$count = 0
$seen = @{ $ProcessId = $true }
$queue = New-Object System.Collections.Queue
$queue.Enqueue($rootProcess)
while ($queue.Count -gt 0) {
  $parent = $queue.Dequeue()
  foreach ($child in @($byParent[[int]$parent.ProcessId])) {
    if (-not $child) { continue }
    $id = [int]$child.ProcessId
    if ($seen.ContainsKey($id)) { continue }
    if ($child.CreationDate -lt $parent.CreationDate) { continue }
    $seen[$id] = $true
    if ($child.Name -ieq 'msedgewebview2.exe') { $count++ }
    $queue.Enqueue($child)
  }
}
$count
