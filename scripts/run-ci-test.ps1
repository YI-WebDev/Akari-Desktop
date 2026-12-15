# Cargo passes the test executable and its arguments. Only the Win32 integration test
# needs an ordinary account: the real app refuses to fill from an elevated process.
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT -or $env:GITHUB_ACTIONS -ne 'true' -or $env:AKARI_RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Only for a GitHub-hosted Windows runner.'
}

$program = $args[0]
$testArgs = @($args | Select-Object -Skip 1)
if ([IO.Path]::GetFileName($program) -notmatch '^win32_app-[0-9a-f]+\.exe$') {
    & $program @testArgs
    exit $LASTEXITCODE
}

# No password in the command line, file system, logs or workflow outputs.
$name = 'akari' + [guid]::NewGuid().ToString('N').Substring(0, 12)
$secret = ConvertTo-SecureString ([Convert]::ToBase64String([Security.Cryptography.RandomNumberGenerator]::GetBytes(32)) + 'Zz1!') -AsPlainText -Force
$user = New-LocalUser -Name $name -Password $secret -Description 'Temporary Win32 test user'
try {
    $users = Get-LocalGroup -SID 'S-1-5-32-545'
    if ($user.SID -notin (Get-LocalGroupMember -Group $users).SID) {
        Add-LocalGroupMember -Group $users -Member $user
    }
    $start = [Diagnostics.ProcessStartInfo]::new($program)
    $start.WorkingDirectory = (Get-Location).Path
    $start.UserName = $name
    $start.Domain = $env:COMPUTERNAME
    $start.Password = $secret
    $start.LoadUserProfile = $true
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WindowStyle = 'Hidden'
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    # The runner's private profile is not the test account's temp directory.
    $start.Environment['TEMP'] = $start.Environment['TMP'] = Join-Path $env:SystemRoot 'Temp'
    foreach ($argument in $testArgs) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        $stdout.GetAwaiter().GetResult()
        $stderr.GetAwaiter().GetResult()
        $result = $process.ExitCode
        Write-Host "Win32 test executable exit code: $result"
    } finally {
        $process.Dispose()
    }
} finally {
    Remove-LocalUser -SID $user.SID
    $secret.Dispose()
}
exit $result
