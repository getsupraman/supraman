# Checks of scripts/heavy-lock.ps1's functions: `powershell -File scripts/tests/heavy-lock.tests.ps1`, exit 0 when all pass.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\heavy-lock.ps1')

$failed = 0
function Check([string]$name, [bool]$ok, [string]$detail) {
    if ($ok) { Write-Host "ok   $name" } else { Write-Host "FAIL ${name}: $detail"; $script:failed++ }
}

# A program that exits at once and leaves a child holding the stderr it inherited.
$pidFile = Join-Path ([IO.Path]::GetTempPath()) "heavy-lock-test-$PID.pid"
$script = "`$c = Start-Process powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 30' -NoNewWindow -PassThru; " +
    "Set-Content -LiteralPath '$pidFile' `$c.Id; [Console]::Error.WriteLine('error: LNK2019: unresolved external symbol x'); exit 3"
$clock = [Diagnostics.Stopwatch]::StartNew()
$result = Invoke-Watched 'powershell' @('-NoProfile', '-NonInteractive', '-Command', $script)
$took = $clock.Elapsed.TotalSeconds
$holder = if (Test-Path -LiteralPath $pidFile) { [int](Get-Content -LiteralPath $pidFile) }
if ($holder) { Stop-Process -Id $holder -Force -ErrorAction SilentlyContinue }
Remove-Item -LiteralPath $pidFile -ErrorAction SilentlyContinue

Check 'a child left holding stderr was there' ([bool]$holder) 'no pid written'
Check 'returns once the program exited, not when its child does' ($took -lt 10) "took $([math]::Round($took, 1)) s"
Check 'keeps the exit code' ($result.code -eq 3) "code $($result.code)"
Check 'keeps the LNK lines' (@($result.lnk).Count -eq 1 -and $result.lnk[0] -match 'LNK2019') "lnk $($result.lnk -join ' | ')"

$quick = Invoke-Watched 'powershell' @('-NoProfile', '-NonInteractive', '-Command', "[Console]::Error.WriteLine('one'); [Console]::Error.WriteLine('LNK1120: 1 unresolved externals'); exit 0")
Check 'a program that holds nothing open returns its code and lines' ($quick.code -eq 0 -and @($quick.lnk).Count -eq 1) "code $($quick.code), lnk $($quick.lnk -join ' | ')"

if ($failed) { exit 1 }
exit 0
