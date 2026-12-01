# Runs a game build for a test driven step by step: start it, look at a capture, send a press, repeat.
# Presses go through the autopilot driver's live file, so they happen when sent, not on a clock.
# Captures and logs hold game content: use an untracked run folder.
#   tools/live.ps1 start -RunDir <folder> -Exe <program> -GameRoot <folder> -Entry <executable>
#                  [-UserRoot <folder>] [-CacheRoot <folder>] [-Resolution 1280x720] [-Adapter -1]
#                  [-Extra '--setting=value']
# Put grawbox-recipes.bin beside the program first, or every shader compiles when first drawn.
# The cache defaults to <run folder>\cache; pass a shared one to keep compiled pipelines between runs.
#   tools/live.ps1 press -RunDir <folder> -Line 'A hold 0.2'      a pad script line without its time
#   tools/live.ps1 shot -RunDir <folder> [-Name <file name>]      prints the capture's path
#   tools/live.ps1 wait -RunDir <folder> [-Pattern <regex>] [-MinDraws <n>] [-Timeout 120]
#                  until a new line of the run's log matches the regex (case-sensitive), or a frame has
#                  at least n draws on average; with both, whichever comes first; fails on timeout or exit.
#                  start has frame stats logged every 60 frames, unless GRAWBOX_D3D_STATS_FRAMES is
#                  already set: with 0 there are none, and -MinDraws only times out
#   tools/live.ps1 stop -RunDir <folder>
# Wait for what the game shows (wait, or shot and look), never a fixed time.
# -UserRoot is copied into the run folder, so the saves there stay as they were.
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)][ValidateSet('start', 'press', 'shot', 'wait', 'stop')][string]$Action,
    [Parameter(Mandatory)][string]$RunDir,
    [string]$Exe,
    [string]$GameRoot,
    [string]$Entry,
    [string]$UserRoot,
    [string]$CacheRoot,
    [string]$Resolution = '1280x720',
    [int]$Adapter = -1,
    [string[]]$Extra = @(),
    [string]$Line,
    [string]$Name,
    [string]$Pattern,
    [int]$MinDraws,
    [int]$Timeout = 120
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $RunDir | Out-Null
$RunDir = (Resolve-Path -LiteralPath $RunDir).Path
$pidFile = Join-Path $RunDir 'pid.txt'
$padFile = Join-Path $RunDir 'pad-live.txt'

# pid.txt holds the process id and start time, so a reused id is never taken for the game.
function Get-Game {
    if (-not (Test-Path -LiteralPath $pidFile)) { throw 'no game started in this run folder' }
    $id, $started = (Get-Content -LiteralPath $pidFile -Raw).Trim() -split ' '
    $game = Get-Process -Id ([int]$id) -ErrorAction SilentlyContinue
    if (-not $game -or $game.StartTime.ToFileTimeUtc() -ne [long]$started) {
        throw 'the game is no longer running'
    }
    $game
}

# Quoted for the command line; a trailing backslash would escape the closing quote.
function Format-Argument([string]$Text) { '"' + $Text.TrimEnd('\') + '"' }

switch ($Action) {
    'start' {
        if (-not ($Exe -and $GameRoot -and $Entry)) { throw 'start needs -Exe, -GameRoot and -Entry' }
        # The game starts in the run folder: relative paths must not reach it.
        $GameRoot = (Resolve-Path -LiteralPath $GameRoot).Path
        $Exe = (Resolve-Path -LiteralPath $Exe).Path
        $user = Join-Path $RunDir 'user'
        if ($UserRoot -and -not (Test-Path -LiteralPath $user)) { Copy-Item -Recurse -LiteralPath $UserRoot $user }
        Set-Content -LiteralPath $padFile -Value $null -NoNewline
        if (-not $CacheRoot) { $CacheRoot = Join-Path $RunDir 'cache' }
        New-Item -ItemType Directory -Force $CacheRoot | Out-Null
        $arguments = @(
            "--title.game_root=$GameRoot", "--title.entry=$Entry", "--app.user_root=$user",
            "--app.cache_root=$((Resolve-Path -LiteralPath $CacheRoot).Path)",
            '--gpu.driver=d3d12', "--gpu.d3d12.adapter=$Adapter", '--ui.fullscreen=false',
            "--ui.resolution=$Resolution", "--log.file_name=$RunDir\run.log", '--hid.drivers=autopilot'
        ) + $Extra
        $env:GRAWBOX_PAD_LIVE = $padFile
        # Frame stats every 60 frames (about a second), for wait -MinDraws; a caller's value stays,
        # even 0, which turns them off.
        $stats = $env:GRAWBOX_D3D_STATS_FRAMES
        if (-not $stats) { $env:GRAWBOX_D3D_STATS_FRAMES = '60' }
        try {
            $game = Start-Process $Exe -ArgumentList ($arguments | ForEach-Object { Format-Argument $_ }) `
                -PassThru -WorkingDirectory $RunDir
        } finally {
            Remove-Item Env:\GRAWBOX_PAD_LIVE
            if (-not $stats) { Remove-Item Env:\GRAWBOX_D3D_STATS_FRAMES }
        }
        Set-Content -LiteralPath $pidFile -Value "$($game.Id) $($game.StartTime.ToFileTimeUtc())"
        "started, process $($game.Id)"
    }
    'press' {
        $null = Get-Game
        if (-not $Line) { throw 'press needs -Line' }
        # The driver reads the file every 50 ms and can have it open: try again for a moment.
        for ($try = 1; ; ++$try) {
            try {
                Add-Content -LiteralPath $padFile -Value "0 $Line" -ErrorAction Stop
                break
            } catch {
                if ($try -ge 20) { throw }
                Start-Sleep -Milliseconds 25
            }
        }
        "sent: $Line"
    }
    'shot' {
        $game = Get-Game
        Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System; using System.Drawing; using System.Runtime.InteropServices;
public static class LiveCapture {
    struct Rect { public int L, T, R, B; }
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out Rect r);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    public static string Save(IntPtr h, string file) {
        // PowerShell is not DPI aware: without this, sizes come back divided by the display scale.
        SetThreadDpiAwarenessContext(new IntPtr(-4));  // per monitor v2
        Rect r;
        if (!GetClientRect(h, out r) || r.R <= 0 || r.B <= 0) return "no window";
        using (var b = new Bitmap(r.R, r.B)) {
            using (var g = Graphics.FromImage(b)) {
                IntPtr dc = g.GetHdc(); PrintWindow(h, dc, 3); g.ReleaseHdc(dc);
            }
            b.Save(file);
        }
        return file;
    }
}
'@
        if (-not $Name) { $Name = 'shot-{0:yyyyMMdd-HHmmss-fff}.png' -f (Get-Date) }
        [LiveCapture]::Save($game.MainWindowHandle, (Join-Path $RunDir $Name))
    }
    'wait' {
        $game = Get-Game
        $draws = $PSBoundParameters.ContainsKey('MinDraws')
        if (-not $Pattern -and -not $draws) { throw 'wait needs -Pattern or -MinDraws' }
        # Built here, so a bad pattern fails now instead of looking like a timeout.
        $regex = if ($Pattern) {
            try { [regex]::new($Pattern) } catch { throw "bad -Pattern: $($_.Exception.InnerException.Message)" }
        }
        $log = Join-Path $RunDir 'run.log'
        $stat = [regex]'GRAW native: frames \d+ \| per frame: draws ([\d.]+)'
        # Only lines written from now on count: the rest of a line half written now is skipped.
        $offset = 0
        $partial = $false
        if (Test-Path -LiteralPath $log) {
            $stream = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite')
            try {
                $offset = $stream.Length
                if ($offset -gt 0) { $stream.Seek($offset - 1, 'Begin') | Out-Null; $partial = $stream.ReadByte() -ne 10 }
            } finally {
                $stream.Dispose()
            }
        }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ($true) {
            # Checked before reading, so the last lines of a game that exits are still read.
            $exited = $game.HasExited
            if (Test-Path -LiteralPath $log) {
                $stream = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite')
                try {
                    if ($stream.Length -gt $offset) {
                        $stream.Seek($offset, 'Begin') | Out-Null
                        $text = (New-Object IO.StreamReader $stream).ReadToEnd()
                        if ($exited -and -not $text.EndsWith("`n")) { $text += "`n" }  # nothing more comes
                        $complete = $text.LastIndexOf("`n")
                        if ($complete -ge 0) {
                            $offset += [Text.Encoding]::UTF8.GetByteCount($text.Substring(0, $complete + 1))
                            $lines = $text.Substring(0, $complete).Split("`n")
                            if ($partial) { $lines = $lines | Select-Object -Skip 1; $partial = $false }
                            foreach ($l in $lines) {
                                $l = $l.TrimEnd("`r")  # so a pattern can end in $
                                $m = $stat.Match($l)
                                if (($regex -and $regex.IsMatch($l)) -or
                                    ($draws -and $m.Success -and [double]$m.Groups[1].Value -ge $MinDraws)) {
                                    '{0:N1} s: {1}' -f $clock.Elapsed.TotalSeconds, $l.Trim()
                                    return
                                }
                            }
                        }
                    }
                } finally {
                    $stream.Dispose()
                }
            }
            if ($exited) { throw 'the game exited while waiting' }
            if ($clock.Elapsed.TotalSeconds -ge $Timeout) { throw "nothing matched in $Timeout s" }
            Start-Sleep -Milliseconds 250  # polling the log
        }
    }
    'stop' {
        $game = Get-Game
        Stop-Process -Id $game.Id -Force -Confirm:$false
        Remove-Item -LiteralPath $pidFile
        'stopped'
    }
}
