# Aetos Glassmorphism Launcher (WPF + Windows 11 DWM Acrylic Backdrop)
# Reads/writes the exact same options.ini, data\7952987A\settings.ini, bindings.ini,
# launcher.ini, and mods.ini used by Aetos (larp.exe) and the in-game F10 menu.
param(
    [string]$Root = (Split-Path -Parent $PSScriptRoot),
    [switch]$NoStart,
    [int]$Tab = 0,
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

# Hide console host & expose Win11 DWM Glassmorphism / Acrylic backdrop helpers.
Add-Type -Namespace AetosLauncher -Name Native -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern System.IntPtr GetConsoleWindow();
[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr hwnd, int nCmdShow);
[DllImport("dwmapi.dll")] public static extern int DwmSetWindowAttribute(System.IntPtr hwnd, int attr, ref int attrValue, int attrSize);

public static void EnableGlass(System.IntPtr hwnd) {
    int dark = 1;
    DwmSetWindowAttribute(hwnd, 20, ref dark, 4);      // DWMWA_USE_IMMERSIVE_DARK_MODE
    int corner = 2;
    DwmSetWindowAttribute(hwnd, 33, ref corner, 4);    // DWMWA_WINDOW_CORNER_PREFERENCE = Round
    int backdrop = 3;                                  // DWMSBT_TRANSIENTWINDOW (Acrylic)
    int hr = DwmSetWindowAttribute(hwnd, 38, ref backdrop, 4);
    if (hr != 0) {
        backdrop = 2;                                  // DWMSBT_MAINWINDOW (Mica fallback)
        DwmSetWindowAttribute(hwnd, 38, ref backdrop, 4);
    }
}
'@
[void][AetosLauncher.Native]::ShowWindow([AetosLauncher.Native]::GetConsoleWindow(), 0)

# --- Config paths ---
$ini          = Join-Path $Root 'options.ini'
$stateFile    = Join-Path $Root 'launcher.ini'
$settingsFile = Join-Path $Root 'data\7952987A\settings.ini'
$gameDirFile  = Join-Path $Root 'game-dir.txt'
$bindFile     = Join-Path $Root 'bindings.ini'
$modsIniFile  = Join-Path $Root 'mods.ini'
$rootModsDir  = Join-Path $Root 'mods'
$binModsDir   = Join-Path $PSScriptRoot 'mods'
$localModsDir = Join-Path $env:LOCALAPPDATA 'larp\mods'
$logoPngPath  = Join-Path $PSScriptRoot 'aetos-logo.png'
$logoIcoPath  = Join-Path $PSScriptRoot 'aetos-logo.ico'
$utf8NoBom    = New-Object System.Text.UTF8Encoding($false)

# --- File helpers ---
function Read-Options {
    $o = @{}
    if (Test-Path $ini) {
        foreach ($line in Get-Content $ini) {
            $t = ($line -replace '[;#].*$', '').Trim()
            if (-not $t) { continue }
            $k, $v = $t -split '=', 2 | ForEach-Object { $_.Trim().ToLowerInvariant() }
            if ($null -ne $v) { $o[$k] = $v }
        }
    }
    $o
}

function Write-Options([System.Collections.IDictionary]$values) {
    $lines = [System.Collections.Generic.List[string]]::new()
    if (Test-Path $ini) { $lines.AddRange([string[]]@(Get-Content $ini)) }
    foreach ($k in $values.Keys) {
        $set = "$k = $($values[$k])"
        $at = -1
        for ($i = 0; $i -lt $lines.Count; $i++) {
            if ($lines[$i] -match "^\s*$([regex]::Escape($k))\s*=") { $at = $i; break }
        }
        if ($at -ge 0) { $lines[$at] = $set } else { $lines.Add($set) }
    }
    [IO.File]::WriteAllLines($ini, [string[]]$lines, $utf8NoBom)
}

function Read-Settings {
    $o = @{}
    if (Test-Path $settingsFile) {
        foreach ($line in [IO.File]::ReadAllLines($settingsFile)) {
            $t = ($line -replace '^\uFEFF', '' -replace ';.*$', '').Trim()
            if (-not $t -or $t.StartsWith('[')) { continue }
            $k, $v = $t -split '=', 2 | ForEach-Object { $_.Trim() }
            if ($null -ne $v) { $o[$k.ToLowerInvariant()] = $v }
        }
    }
    $o
}

function Write-Settings([System.Collections.IDictionary]$values) {
    $lines = [System.Collections.Generic.List[string]]::new()
    if (Test-Path $settingsFile) { $lines.AddRange([string[]][IO.File]::ReadAllLines($settingsFile)) }
    if ($lines.Count -eq 0) { $lines.Add('[picture]') }
    foreach ($k in $values.Keys) {
        $set = "$k = $($values[$k])"
        $at = -1
        for ($i = 0; $i -lt $lines.Count; $i++) {
            if ($lines[$i] -match "^\s*$([regex]::Escape($k))\s*=") { $at = $i; break }
        }
        if ($at -ge 0) { $lines[$at] = $set; continue }
        $section = -1
        for ($i = 0; $i -lt $lines.Count; $i++) {
            if ($lines[$i].Trim() -eq '[picture]') { $section = $i; break }
        }
        if ($section -ge 0) { $lines.Insert($section + 1, $set) } else { $lines.Insert(0, $set); $lines.Insert(0, '[picture]') }
    }
    New-Item -ItemType Directory -Force (Split-Path $settingsFile) | Out-Null
    [IO.File]::WriteAllLines($settingsFile, [string[]]$lines, $utf8NoBom)
}

# --- Hardware detection ---
$card = try {
    $all = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Basic|Virtual|Remote' })
    $builtIn = '^(AMD )?Radeon\(TM\) Graphics$|^AMD Radeon Graphics$|Radeon(\(TM\))? [0-9]+M|Vega [0-9]+ Graphics|Intel\(R\) (UHD|HD|Iris|Arc\(TM\) Graphics$)|^Intel\(R\) Graphics'
    $dedicated = @($all | Where-Object { $_.Name -notmatch $builtIn })
    if ($dedicated.Count -gt 0) { $dedicated | Select-Object -First 1 } else { $all | Select-Object -First 1 }
} catch { $null }
$gpu      = if ($card) { $card.Name } else { 'Unknown GPU' }
$driver   = if ($card) { $card.DriverVersion } else { '' }
$isAmd    = $gpu -match 'AMD|Radeon'
$isNvidia = $gpu -match 'NVIDIA|GeForce|RTX|GTX'
$isIntel  = $gpu -match 'Intel|Arc'
$vramGb   = 0
try {
    $class = 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
    foreach ($k in @(Get-ChildItem $class -ErrorAction SilentlyContinue | Where-Object { $_.PSChildName -match '^\d{4}$' })) {
        $p = Get-ItemProperty $k.PSPath -ErrorAction SilentlyContinue
        if (-not $p -or $p.DriverDesc -ne $gpu) { continue }
        $m = $p.'HardwareInformation.qwMemorySize'
        if ($m -is [byte[]] -and $m.Length -ge 8) { $m = [BitConverter]::ToUInt64($m, 0) }
        if ($m) { $vramGb = [int][math]::Round([double]$m / 1GB); break }
    }
} catch { }

$opt = Read-Options
function Get-Opt([string]$k, [string]$fallback) { if ($opt.ContainsKey($k)) { $opt[$k] } else { $fallback } }
$gameSet = Read-Settings
function Get-Set([string]$k, [string]$fallback) { if ($gameSet.ContainsKey($k) -and $gameSet[$k] -ne 'default') { $gameSet[$k] } else { $fallback } }

$firstRun = -not (Test-Path $stateFile)
$console = 'x'
if (-not $firstRun) {
    $saved = (Get-Content $stateFile -TotalCount 1).Trim()
    if ($saved -in 'x', 's') { $console = $saved }
}

function Index-Of([object[]]$items, [string]$value) {
    for ($i = 0; $i -lt $items.Count; $i++) { if ($items[$i][1] -eq $value) { return $i } }
    0
}
function Only-For-Card([object[]]$items, [string[]]$hide, [string]$now) {
    $out = @()
    foreach ($i in $items) { if ($i[1] -notin $hide -or $i[1] -eq $now) { $out += , $i } }
    , $out
}
$notHere = @()
if ($isAmd -or $isIntel) { $notHere += 'dlss', 'dlss2', 'dlss3', 'dlss4', 'reflex', 'boost' }
if ($isNvidia -or $isIntel) { $notHere += 'antilag2' }

# --- Option definitions ---
$consoles    = @(@('Xbox Series X (best picture; 12 GB+ VRAM)', 'x'), @('Xbox Series S (lower detail; 8-10 GB)', 's'))
$languages   = @(@('English (default)', 'default'), @('Deutsch', 'de'), @('Francais', 'fr'), @('Polski', 'pl'), @('Turkce', 'tr'), @('Chinese (simplified)', 'zh-CN'), @('Chinese (traditional)', 'zh-TW'))
$resolutions = @(
    @('Game default', 'default'), @('3840x2160 (4K)', '3840x2160'), @('2560x1440 (1440p)', '2560x1440'),
    @('1920x1080 (1080p)', '1920x1080'), @('1664x936', '1664x936'), @('1280x720 (720p)', '1280x720'),
    @('3440x1440 (ultrawide 21:9)', '3440x1440'), @('2560x1080 (ultrawide 21:9)', '2560x1080'),
    @('3840x1600 (ultrawide 21:9)', '3840x1600'), @('5120x1440 (super ultrawide 32:9)', '5120x1440')
)
$displays    = @(@('Windowed', 'off'), @('Borderless fullscreen', 'on'))
$rates       = @(@('30 fps (game native)', '30'), @('40 fps', '40'), @('60 fps (default)', '60'))
$ownUpscaler = if ($isNvidia) { 'dlss' } else { 'fsr' }
$upNow       = Get-Set 'upscaler' $ownUpscaler
$upscalers   = Only-For-Card @(@('FSR (AMD; all GPUs)', 'fsr'), @('DLSS (NVIDIA only)', 'dlss'), @('Game native (no FG)', 'off')) $notHere $upNow
$modes       = @(@('Native (AA only)', 'native'), @('Quality', 'quality'), @('Balanced (default)', 'balanced'), @('Performance', 'performance'), @('Ultra performance', 'ultra performance'))
$sharps      = @(@('Off (default)', 'off'), @('0.2', '0.2'), @('0.4', '0.4'), @('0.6', '0.6'), @('0.8', '0.8'), @('1.0', '1'))
$fgNow       = & {
    $gen = Get-Set 'frame_generator' ''
    $n = Get-Set 'frame_generation' 'off'
    if ($gen -eq 'xess' -and $n -match '^([2-6])x$') {
        'xess' + $Matches[1]
    } elseif ((Get-Opt 'xess_fg' 'off') -match '^[2-6]$') {
        'xess' + $Matches[0]
    } elseif ($n -match '^([2-6])x$') {
        if ($gen -eq 'dlss') { 'dlss' + $Matches[1] } elseif ($gen -eq 'xess') { 'xess' + $Matches[1] } else { 'fsr' + $Matches[1] }
    } else {
        'off'
    }
}
$fgsRaw = @(
    @('Intel XeSS 2x (all GPUs; 12 GB+)', 'xess2'),
    @('Intel XeSS 3x (XeMFG)', 'xess3'),
    @('Intel XeSS 4x (XeMFG)', 'xess4'),
    @('Intel XeSS 5x (XeMFG)', 'xess5'),
    @('Intel XeSS 6x (XeMFG)', 'xess6'),
    @('Off', 'off'),
    @('FSR 2x', 'fsr2'), @('FSR 3x', 'fsr3'), @('FSR 4x', 'fsr4'),
    @('DLSS 2x (NVIDIA)', 'dlss2'), @('DLSS 3x (RTX 50)', 'dlss3'), @('DLSS 4x (RTX 50)', 'dlss4')
)
$fgs         = Only-For-Card $fgsRaw $notHere $fgNow
$lagDefault  = if ($isNvidia) { 'reflex' } elseif ($isAmd) { 'antilag2' } else { 'off' }
$lagNow      = if ((Get-Set 'antilag2' '') -eq 'on') { 'antilag2' } elseif ((Get-Set 'reflex' '') -in 'on', 'boost') { if ($gameSet['reflex'] -eq 'boost') { 'boost' } else { 'reflex' } } elseif ((Get-Set 'antilag2' '') -eq 'off' -or (Get-Set 'reflex' '') -eq 'off') { 'off' } else { $lagDefault }
$lowLagsRaw  = @(
    @('AMD Anti-Lag 2', 'antilag2'), @('NVIDIA Reflex', 'reflex'), @('NVIDIA Reflex + Boost', 'boost'), @('Off', 'off')
)
$lowLags     = Only-For-Card $lowLagsRaw $notHere $lagNow
$textures    = @(@('Full (default)', 'full'), @('1 level down (8 GB VRAM)', '1 level down'), @('2 levels down', '2 levels down'))
$blurs       = @(@('Game default', 'default'), @('Off', 'off'), @('On', 'on'))
$mouseChoices = @(@('Off (gamepad)', 'off'), @('On (1:1 mouse & keyboard)', 'on'))
$mouseNow    = if ((Get-Opt 'darner_mouse' 'default') -in 'on', 'off') { Get-Opt 'darner_mouse' 'off' } else { Get-Set 'darner_mouse' 'off' }
$prompts     = @(@('Auto (follows last device)', 'auto'), @('Keyboard key caps', 'keys'), @('PlayStation symbols', 'playstation'), @('Xbox (default)', 'xbox'))
$firsts      = @(@('Off (default)', 'off'), @('On', 'on'))

$waits       = @(@('Full (default)', 'full'), @('8 ms (smoother)', '8'), @('4 ms (smoothest)', '4'), @('2 ms (ultra low wait)', '2'))
$holds       = @(@('All shaders (default)', 'all'), @('Previously used only (faster)', 'drawn'))
$cores       = @(@('Fast cores (default)', 'fast'), @('Free (Windows scheduler)', 'free'))
$proxies     = @(@('Aetos / larp (default)', 'off'), @('AMD swap chain proxy', 'on'))
$huds        = @(@('HUD-less (default)', 'on'), @('Include HUD in FG', 'off'))
$taa         = @(@('Off with external upscaler (default)', 'auto'), @('Keep game TAA', 'keep'))
$debugOpts   = @(@('On (default)', 'on'), @('Off', 'off'))
$heapOpts    = @(@('Auto (on for AMD)', 'default'), @('On', 'on'), @('Off', 'off'))
$fgVerOpts   = @(@('Auto', 'default'), @('3.1', '3.1'), @('4.0 (RX 9000)', '4.0'))
$threadOpts  = @(@('Max (all cores)', 'max'), @('Fewer (3/4 cores)', 'default'))
$waveOpts    = @(@('Auto', 'default'), @('32', '32'), @('64', '64'))

# --- Mod Manager Logic (reads/writes mods.ini + conflict detection) ---
function Test-PeIsX64([string]$path) {
    try {
        $fs = [IO.File]::OpenRead($path)
        try {
            $dos = New-Object byte[] 64
            if ($fs.Read($dos, 0, 64) -lt 64 -or $dos[0] -ne 0x4D -or $dos[1] -ne 0x5A) { return $null }
            $peOff = [BitConverter]::ToUInt32($dos, 60)
            [void]$fs.Seek($peOff, [IO.SeekOrigin]::Begin)
            $pe = New-Object byte[] 6
            if ($fs.Read($pe, 0, 6) -lt 6 -or $pe[0] -ne 0x50 -or $pe[1] -ne 0x45) { return $null }
            $machine = [BitConverter]::ToUInt16($pe, 4)
            return ($machine -eq 0x8664)
        } finally { $fs.Dispose() }
    } catch { return $null }
}

function Read-ModsConfig {
    $list = [System.Collections.Generic.List[object]]::new()
    $seen = @{}
    if (Test-Path $modsIniFile) {
        foreach ($raw in [IO.File]::ReadAllLines($modsIniFile)) {
            $line = ($raw -replace '^\uFEFF', '').Trim()
            if (-not $line -or $line.StartsWith(';') -or $line.StartsWith('#') -or $line.StartsWith('[')) { continue }
            $parts = $line -split '=', 2
            if ($parts.Count -lt 2) { continue }
            $flag = $parts[0].Trim().ToLowerInvariant()
            $name = $parts[1].Trim()
            if (-not $name) { continue }
            $en = $flag -in 'enabled', 'on', '1', 'true'
            $key = $name.ToLowerInvariant()
            if (-not $seen.ContainsKey($key)) {
                $seen[$key] = $true
                $list.Add([PSCustomObject]@{ FileName = $name; Enabled = $en })
            }
        }
    }
    $list
}

function Save-ModsConfig([object[]]$items) {
    $lines = [System.Collections.Generic.List[string]]::new()
    $lines.Add('; Aetos mod load order and status (top = highest priority, loaded first)')
    $lines.Add('; Format: enabled|disabled = <filename>')
    foreach ($m in $items) {
        $flag = if ($m.Enabled) { 'enabled' } else { 'disabled' }
        $lines.Add("$flag = $($m.FileName)")
    }
    [IO.File]::WriteAllLines($modsIniFile, [string[]]$lines, $utf8NoBom)
}

function Discover-Mods {
    $dirs = @(
        @{ Path = $rootModsDir;  Label = 'mods\' },
        @{ Path = $binModsDir;   Label = 'bin\mods\' },
        @{ Path = $localModsDir; Label = '%LOCALAPPDATA%\larp\mods\' }
    )
    $primary = @{}
    $dups    = @{}
    $hosts   = @{}
    foreach ($d in $dirs) {
        if (-not (Test-Path $d.Path)) { continue }
        $files = @(Get-ChildItem -Path $d.Path -File -ErrorAction SilentlyContinue | Where-Object { $_.Extension -in '.dll', '.asi' } | Sort-Object Name)
        foreach ($f in $files) {
            $k = $f.Name.ToLowerInvariant()
            if ($primary.ContainsKey($k)) {
                if (-not $dups.ContainsKey($k)) { $dups[$k] = [System.Collections.Generic.List[string]]::new() }
                $dups[$k].Add($d.Label)
            } else {
                $primary[$k] = @{ File = $f; Label = $d.Label; Dir = $d.Path }
                if ($k -eq 'vicehook.dll') { $hosts[$d.Path.ToLowerInvariant()] = $f.Name }
            }
        }
    }
    $cfg = Read-ModsConfig
    $ordered = [System.Collections.Generic.List[object]]::new()
    $placed = @{}
    foreach ($c in $cfg) {
        $k = $c.FileName.ToLowerInvariant()
        if ($primary.ContainsKey($k) -and -not $placed.ContainsKey($k)) {
            $placed[$k] = $true
            $ordered.Add(@{ Key = $k; Enabled = $c.Enabled })
        }
    }
    foreach ($k in ($primary.Keys | Sort-Object)) {
        if (-not $placed.ContainsKey($k)) {
            $ordered.Add(@{ Key = $k; Enabled = $true })
        }
    }

    $enabledByKey = @{}
    foreach ($o in $ordered) { $enabledByKey[$o.Key] = $o.Enabled }

    # Stem map + companion subfolder file overlap scan
    $stems = @{}
    $folderFiles = @{}
    foreach ($o in $ordered) {
        $p = $primary[$o.Key]
        $stem = [IO.Path]::GetFileNameWithoutExtension($p.File.Name).ToLowerInvariant()
        if (-not $stems.ContainsKey($stem)) { $stems[$stem] = [System.Collections.Generic.List[string]]::new() }
        $stems[$stem].Add($p.File.Name)
        if ($o.Enabled) {
            $subDir = Join-Path $p.Dir ([IO.Path]::GetFileNameWithoutExtension($p.File.Name))
            if (Test-Path $subDir -PathType Container) {
                $rels = @(Get-ChildItem -Path $subDir -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName.Substring($subDir.Length + 1).ToLowerInvariant() })
                if ($rels.Count -gt 0) { $folderFiles[$p.File.Name] = $rels }
            }
        }
    }

    # Build entries and conflict report
    $entries = [System.Collections.Generic.List[object]]::new()
    $allConflicts = [System.Collections.Generic.List[string]]::new()
    $claimedFiles = @{}

    $prio = 1
    foreach ($o in $ordered) {
        $k = $o.Key
        $p = $primary[$k]
        $f = $p.File
        $isAsi = $f.Extension.ToLowerInvariant() -eq '.asi'
        $hostInDir = $hosts[$p.Dir.ToLowerInvariant()]
        $managed = $null
        if ($isAsi -and $hostInDir) {
            $hostEnabled = $enabledByKey[$hostInDir.ToLowerInvariant()]
            if ($hostEnabled) { $managed = $hostInDir }
        }
        $modConflicts = [System.Collections.Generic.List[string]]::new()
        if ($dups.ContainsKey($k)) {
            $msg = "$($f.Name): duplicate found in $($dups[$k] -join ', ') (shadowed by $($p.Label))"
            $modConflicts.Add($msg); $allConflicts.Add($msg)
        }
        $stem = [IO.Path]::GetFileNameWithoutExtension($f.Name).ToLowerInvariant()
        if ($stems[$stem].Count -gt 1) {
            $others = @($stems[$stem] | Where-Object { $_ -ne $f.Name })
            $msg = "$($f.Name): same base name as $($others -join ', ')"
            $modConflicts.Add($msg); $allConflicts.Add($msg)
        }
        if ((Test-PeIsX64 $f.FullName) -eq $false) {
            $msg = "$($f.Name): 32-bit x86 binary detected (Aetos requires 64-bit x64)"
            $modConflicts.Add($msg); $allConflicts.Add($msg)
        }
        if ($isAsi -and $hostInDir -and -not $managed -and $o.Enabled) {
            $msg = "$($f.Name): $hostInDir in same folder is disabled (will load directly instead of via host)"
            $modConflicts.Add($msg); $allConflicts.Add($msg)
        }
        if ($o.Enabled -and $folderFiles.ContainsKey($f.Name)) {
            foreach ($rel in $folderFiles[$f.Name]) {
                if ($claimedFiles.ContainsKey($rel)) {
                    $winner = $claimedFiles[$rel]
                    $msg = "$($f.Name) conflicts with $winner on '$rel' ($winner wins by higher priority)"
                    $modConflicts.Add($msg); $allConflicts.Add($msg)
                } else {
                    $claimedFiles[$rel] = $f.Name
                }
            }
        }

        $kindText = if ($managed) { "ASI · via $managed" } elseif ($isAsi) { 'ASI Plugin' } else { 'DLL Mod' }
        $entries.Add([PSCustomObject]@{
            Priority      = $prio
            PriorityLabel = "#$prio"
            FileName      = $f.Name
            DisplayName   = [IO.Path]::GetFileNameWithoutExtension($f.Name)
            FullPath      = $f.FullName
            FolderLabel   = $p.Label
            KindLabel     = $kindText
            Enabled       = [bool]$o.Enabled
            ConflictCount = $modConflicts.Count
            ConflictBadge = if ($modConflicts.Count -gt 0) { "$($modConflicts.Count) conflict(s)" } else { 'Clean' }
        })
        $prio++
    }
    return @{ Entries = $entries; Conflicts = $allConflicts }
}

# --- XAML Glassmorphism UI (Monochrome Frosted Glass + Left Sidebar matching F10) ---
[xml]$xaml = @'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        Title="Aetos Launcher"
        Width="980" Height="650"
        MinWidth="900" MinHeight="600"
        WindowStartupLocation="CenterScreen"
        WindowStyle="None"
        ResizeMode="CanMinimize"
        Background="#DC111217"
        Foreground="#F2F4F8"
        FontFamily="Montserrat, Segoe UI Variable Display, Segoe UI"
        TextOptions.TextFormattingMode="Ideal"
        TextOptions.TextRenderingMode="ClearType"
        UseLayoutRounding="True">
    <Window.Resources>
        <!-- Frosted Scrollbar -->
        <Style TargetType="ScrollBar">
            <Setter Property="Width" Value="6"/>
            <Setter Property="Background" Value="Transparent"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="ScrollBar">
                        <Grid Background="Transparent">
                            <Track Name="PART_Track" IsDirectionReversed="True">
                                <Track.Thumb>
                                    <Thumb>
                                        <Thumb.Template>
                                            <ControlTemplate TargetType="Thumb">
                                                <Border CornerRadius="3" Background="#44FFFFFF" Margin="1,2"/>
                                            </ControlTemplate>
                                        </Thumb.Template>
                                    </Thumb>
                                </Track.Thumb>
                            </Track>
                        </Grid>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <!-- Sidebar Tab RadioButton -->
        <Style x:Key="SideTab" TargetType="RadioButton">
            <Setter Property="Foreground" Value="#B8C0CE"/>
            <Setter Property="Background" Value="Transparent"/>
            <Setter Property="BorderBrush" Value="Transparent"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Margin" Value="12,3"/>
            <Setter Property="Padding" Value="14,11"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="RadioButton">
                        <Border x:Name="bg" CornerRadius="10" Background="{TemplateBinding Background}"
                                BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}">
                            <Grid>
                                <Border x:Name="pill" Width="3" Height="28" CornerRadius="1.5" HorizontalAlignment="Left"
                                        Margin="3,0,0,0" Background="#F6F8FC" Visibility="Collapsed"/>
                                <ContentPresenter Margin="{TemplateBinding Padding}" VerticalAlignment="Center"/>
                            </Grid>
                        </Border>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsMouseOver" Value="True">
                                <Setter TargetName="bg" Property="Background" Value="#14FFFFFF"/>
                                <Setter TargetName="bg" Property="BorderBrush" Value="#20FFFFFF"/>
                                <Setter Property="Foreground" Value="#F6F8FC"/>
                            </Trigger>
                            <Trigger Property="IsChecked" Value="True">
                                <Setter TargetName="bg" Property="Background" Value="#1EFFFFFF"/>
                                <Setter TargetName="bg" Property="BorderBrush" Value="#32FFFFFF"/>
                                <Setter TargetName="pill" Property="Visibility" Value="Visible"/>
                                <Setter Property="Foreground" Value="#FFFFFF"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <!-- Glass Secondary Button -->
        <Style x:Key="GlassBtn" TargetType="Button">
            <Setter Property="Foreground" Value="#E8ECF4"/>
            <Setter Property="Background" Value="#16FFFFFF"/>
            <Setter Property="BorderBrush" Value="#2AFFFFFF"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="Padding" Value="14,7"/>
            <Setter Property="FontSize" Value="12.5"/>
            <Setter Property="FontWeight" Value="Medium"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="Button">
                        <Border x:Name="b" CornerRadius="8" Background="{TemplateBinding Background}"
                                BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}"
                                Padding="{TemplateBinding Padding}">
                            <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
                        </Border>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsMouseOver" Value="True">
                                <Setter TargetName="b" Property="Background" Value="#26FFFFFF"/>
                                <Setter TargetName="b" Property="BorderBrush" Value="#46FFFFFF"/>
                            </Trigger>
                            <Trigger Property="IsPressed" Value="True">
                                <Setter TargetName="b" Property="Background" Value="#32FFFFFF"/>
                            </Trigger>
                            <Trigger Property="IsEnabled" Value="False">
                                <Setter Property="Opacity" Value="0.4"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <!-- Luminous Primary Button -->
        <Style x:Key="PrimaryBtn" TargetType="Button" BasedOn="{StaticResource GlassBtn}">
            <Setter Property="Foreground" Value="#101218"/>
            <Setter Property="Background" Value="#F2F4F8"/>
            <Setter Property="BorderBrush" Value="#FFFFFFFF"/>
            <Setter Property="FontWeight" Value="SemiBold"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="Button">
                        <Border x:Name="b" CornerRadius="8" Background="{TemplateBinding Background}"
                                BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="1"
                                Padding="{TemplateBinding Padding}">
                            <ContentPresenter HorizontalAlignment="Center" VerticalAlignment="Center"/>
                        </Border>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsMouseOver" Value="True">
                                <Setter TargetName="b" Property="Background" Value="#FFFFFF"/>
                            </Trigger>
                            <Trigger Property="IsPressed" Value="True">
                                <Setter TargetName="b" Property="Background" Value="#D8DCE6"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <!-- Dark Frosted ComboBox -->
        <Style TargetType="ComboBox">
            <Setter Property="Foreground" Value="#F2F4F8"/>
            <Setter Property="Background" Value="#14FFFFFF"/>
            <Setter Property="BorderBrush" Value="#28FFFFFF"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="Height" Value="32"/>
            <Setter Property="FontSize" Value="12.5"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="ComboBox">
                        <Grid>
                            <ToggleButton Name="ToggleButton" Focusable="False" ClickMode="Press"
                                          IsChecked="{Binding Path=IsDropDownOpen, Mode=TwoWay, RelativeSource={RelativeSource TemplatedParent}}">
                                <ToggleButton.Template>
                                    <ControlTemplate TargetType="ToggleButton">
                                        <Border x:Name="bd" CornerRadius="7" Background="#14FFFFFF" BorderBrush="#28FFFFFF" BorderThickness="1">
                                            <Grid>
                                                <Grid.ColumnDefinitions>
                                                    <ColumnDefinition Width="*"/>
                                                    <ColumnDefinition Width="28"/>
                                                </Grid.ColumnDefinitions>
                                                <Path Grid.Column="1" Data="M 0 0 L 4 4 L 8 0" Stroke="#C4CCD8" StrokeThickness="1.5"
                                                      HorizontalAlignment="Center" VerticalAlignment="Center"/>
                                            </Grid>
                                        </Border>
                                        <ControlTemplate.Triggers>
                                            <Trigger Property="IsMouseOver" Value="True">
                                                <Setter TargetName="bd" Property="Background" Value="#20FFFFFF"/>
                                                <Setter TargetName="bd" Property="BorderBrush" Value="#42FFFFFF"/>
                                            </Trigger>
                                        </ControlTemplate.Triggers>
                                    </ControlTemplate>
                                </ToggleButton.Template>
                            </ToggleButton>
                            <ContentPresenter Name="ContentSite" IsHitTestVisible="False"
                                              Content="{TemplateBinding SelectionBoxItem}"
                                              ContentTemplate="{TemplateBinding SelectionBoxItemTemplate}"
                                              Margin="11,0,30,0" VerticalAlignment="Center" HorizontalAlignment="Left"/>
                            <Popup Name="Popup" Placement="Bottom" IsOpen="{TemplateBinding IsDropDownOpen}"
                                   AllowsTransparency="True" Focusable="False" PopupAnimation="Fade">
                                <Border MinWidth="{TemplateBinding ActualWidth}" MaxHeight="260" Margin="0,4,0,0"
                                        CornerRadius="8" Background="#F5181A22" BorderBrush="#34FFFFFF" BorderThickness="1" Padding="4">
                                    <ScrollViewer SnapsToDevicePixels="True" VerticalScrollBarVisibility="Auto">
                                        <StackPanel IsItemsHost="True"/>
                                    </ScrollViewer>
                                </Border>
                            </Popup>
                        </Grid>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsEnabled" Value="False">
                                <Setter Property="Opacity" Value="0.42"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <Style TargetType="ComboBoxItem">
            <Setter Property="Foreground" Value="#DCE0E8"/>
            <Setter Property="Background" Value="Transparent"/>
            <Setter Property="Padding" Value="10,6"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="ComboBoxItem">
                        <Border x:Name="bd" CornerRadius="5" Background="{TemplateBinding Background}" Padding="{TemplateBinding Padding}">
                            <ContentPresenter/>
                        </Border>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsHighlighted" Value="True">
                                <Setter TargetName="bd" Property="Background" Value="#24FFFFFF"/>
                                <Setter Property="Foreground" Value="#FFFFFF"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <!-- Dark Frosted TextBox -->
        <Style TargetType="TextBox">
            <Setter Property="Foreground" Value="#F2F4F8"/>
            <Setter Property="CaretBrush" Value="#FFFFFF"/>
            <Setter Property="Background" Value="#12FFFFFF"/>
            <Setter Property="BorderBrush" Value="#26FFFFFF"/>
            <Setter Property="BorderThickness" Value="1"/>
            <Setter Property="Padding" Value="0"/>
            <Setter Property="VerticalContentAlignment" Value="Center"/>
            <Setter Property="FontSize" Value="12.5"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="TextBox">
                        <Border CornerRadius="7" Background="{TemplateBinding Background}"
                                BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}"
                                Padding="10,0">
                            <ScrollViewer x:Name="PART_ContentHost" VerticalAlignment="Center" Margin="0"/>
                        </Border>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>

        <!-- Frosted Toggle Switch CheckBox -->
        <Style x:Key="GlassToggle" TargetType="CheckBox">
            <Setter Property="Foreground" Value="#E6EAF2"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Template">
                <Setter.Value>
                    <ControlTemplate TargetType="CheckBox">
                        <StackPanel Orientation="Horizontal" VerticalAlignment="Center">
                            <Border x:Name="track" Width="38" Height="20" CornerRadius="10" Background="#1CFFFFFF" BorderBrush="#34FFFFFF" BorderThickness="1">
                                <Ellipse x:Name="knob" Width="14" Height="14" Fill="#C0C8D4" HorizontalAlignment="Left" Margin="2,0,0,0"/>
                            </Border>
                            <ContentPresenter Margin="10,0,0,0" VerticalAlignment="Center"/>
                        </StackPanel>
                        <ControlTemplate.Triggers>
                            <Trigger Property="IsChecked" Value="True">
                                <Setter TargetName="track" Property="Background" Value="#E8EDF5"/>
                                <Setter TargetName="track" Property="BorderBrush" Value="#FFFFFFFF"/>
                                <Setter TargetName="knob" Property="Fill" Value="#14161D"/>
                                <Setter TargetName="knob" Property="HorizontalAlignment" Value="Right"/>
                                <Setter TargetName="knob" Property="Margin" Value="0,0,2,0"/>
                            </Trigger>
                        </ControlTemplate.Triggers>
                    </ControlTemplate>
                </Setter.Value>
            </Setter>
        </Style>
    </Window.Resources>

    <Border BorderBrush="#28FFFFFF" BorderThickness="1" CornerRadius="12" ClipToBounds="True">
        <Grid>
            <Grid.ColumnDefinitions>
                <ColumnDefinition Width="236"/>
                <ColumnDefinition Width="*"/>
            </Grid.ColumnDefinitions>

            <!-- Left Smoked Glass Sidebar -->
            <Border Grid.Column="0" Background="#5A06070B" BorderBrush="#1CFFFFFF" BorderThickness="0,0,1,0">
                <Grid>
                    <Grid.RowDefinitions>
                        <RowDefinition Height="70"/>
                        <RowDefinition Height="*"/>
                        <RowDefinition Height="Auto"/>
                    </Grid.RowDefinitions>

                    <!-- Brand Header (draggable) -->
                    <Border Name="DragSidebar" Grid.Row="0" Background="Transparent" BorderBrush="#14FFFFFF" BorderThickness="0,0,0,1" Margin="14,0">
                        <DockPanel VerticalAlignment="Center">
                            <Image Name="LogoImg" Width="38" Height="26" Stretch="Uniform" VerticalAlignment="Center" Margin="2,0,10,0"/>
                            <TextBlock Text="AETOS" FontSize="17" FontWeight="SemiBold" Foreground="#F6F8FC" VerticalAlignment="Center"/>
                            <Border DockPanel.Dock="Right" HorizontalAlignment="Right" CornerRadius="6" Background="#16FFFFFF" BorderBrush="#24FFFFFF" BorderThickness="1" Padding="7,2" VerticalAlignment="Center">
                                <TextBlock Text="1.0" FontSize="11" FontWeight="SemiBold" Foreground="#D4DAE6"/>
                            </Border>
                        </DockPanel>
                    </Border>

                    <!-- Vertical Sidebar Navigation -->
                    <StackPanel Grid.Row="1" Margin="0,12,0,0">
                        <RadioButton Name="TabStart" Style="{StaticResource SideTab}" GroupName="Nav" IsChecked="True">
                            <StackPanel>
                                <TextBlock Text="Start" FontSize="13.5" FontWeight="SemiBold"/>
                                <TextBlock Text="Hardware, folder &amp; presets" FontSize="11" Foreground="#8892A2" Margin="0,2,0,0"/>
                            </StackPanel>
                        </RadioButton>
                        <RadioButton Name="TabGraphics" Style="{StaticResource SideTab}" GroupName="Nav">
                            <StackPanel>
                                <TextBlock Text="Graphics" FontSize="13.5" FontWeight="SemiBold"/>
                                <TextBlock Text="Display, upscaler &amp; FG" FontSize="11" Foreground="#8892A2" Margin="0,2,0,0"/>
                            </StackPanel>
                        </RadioButton>
                        <RadioButton Name="TabControls" Style="{StaticResource SideTab}" GroupName="Nav">
                            <StackPanel>
                                <TextBlock Text="Controls" FontSize="13.5" FontWeight="SemiBold"/>
                                <TextBlock Text="Mouse, prompts &amp; keys" FontSize="11" Foreground="#8892A2" Margin="0,2,0,0"/>
                            </StackPanel>
                        </RadioButton>
                        <RadioButton Name="TabMods" Style="{StaticResource SideTab}" GroupName="Nav">
                            <StackPanel>
                                <TextBlock Text="Mods" FontSize="13.5" FontWeight="SemiBold"/>
                                <TextBlock Text="Priority, toggle &amp; conflicts" FontSize="11" Foreground="#8892A2" Margin="0,2,0,0"/>
                            </StackPanel>
                        </RadioButton>
                        <RadioButton Name="TabProblems" Style="{StaticResource SideTab}" GroupName="Nav">
                            <StackPanel>
                                <TextBlock Text="Problems" FontSize="13.5" FontWeight="SemiBold"/>
                                <TextBlock Text="Fixes &amp; diagnostics" FontSize="11" Foreground="#8892A2" Margin="0,2,0,0"/>
                            </StackPanel>
                        </RadioButton>
                    </StackPanel>

                    <!-- Sidebar Bottom Utility Buttons -->
                    <StackPanel Grid.Row="2" Margin="14,0,14,14">
                        <Button Name="BtnLogs" Style="{StaticResource GlassBtn}" Content="Open logs folder" Margin="0,0,0,6"/>
                        <Button Name="BtnZipLogs" Style="{StaticResource GlassBtn}" Content="Zip logs for report"/>
                    </StackPanel>
                </Grid>
            </Border>

            <!-- Right Main Content + Top Bar + Footer -->
            <Grid Grid.Column="1">
                <Grid.RowDefinitions>
                    <RowDefinition Height="52"/>
                    <RowDefinition Height="*"/>
                    <RowDefinition Height="68"/>
                </Grid.RowDefinitions>

                <!-- Top Draggable Header Bar -->
                <Border Name="DragTop" Grid.Row="0" Background="Transparent" Padding="24,0,14,0">
                    <DockPanel VerticalAlignment="Center">
                        <TextBlock Name="PageTitle" Text="Start" FontSize="19" FontWeight="SemiBold" Foreground="#F6F8FC" VerticalAlignment="Center"/>
                        <StackPanel DockPanel.Dock="Right" Orientation="Horizontal" HorizontalAlignment="Right">
                            <Button Name="BtnMin" Style="{StaticResource GlassBtn}" Content="—" Width="34" Height="28" Padding="0" Margin="0,0,6,0" Background="Transparent" BorderBrush="Transparent"/>
                            <Button Name="BtnClose" Style="{StaticResource GlassBtn}" Content="✕" Width="34" Height="28" Padding="0" Background="Transparent" BorderBrush="Transparent"/>
                        </StackPanel>
                    </DockPanel>
                </Border>

                <!-- Page Containers -->
                <Grid Grid.Row="1" Margin="22,4,22,8">
                    <!-- PAGE 0: START -->
                    <ScrollViewer Name="PageStart" VerticalScrollBarVisibility="Auto">
                        <StackPanel Margin="0,0,8,0">
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,12" Margin="0,0,0,12">
                                <StackPanel>
                                    <TextBlock Name="TxtGpuInfo" FontSize="13" FontWeight="SemiBold" Foreground="#F2F4F8"/>
                                    <TextBlock Name="TxtHardwareWarn" FontSize="11.5" Foreground="#E4BE84" Margin="0,4,0,0" TextWrapping="Wrap" Visibility="Collapsed"/>
                                </StackPanel>
                            </Border>

                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14" Margin="0,0,0,12">
                                <StackPanel>
                                    <TextBlock Text="Game folder" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,8"/>
                                    <Grid>
                                        <Grid.ColumnDefinitions>
                                            <ColumnDefinition Width="*"/>
                                            <ColumnDefinition Width="Auto"/>
                                        </Grid.ColumnDefinitions>
                                        <TextBox Name="TxtGameDir" IsReadOnly="True" Height="34"/>
                                        <Button Name="BtnBrowse" Grid.Column="1" Style="{StaticResource GlassBtn}" Content="Browse..." Margin="8,0,0,0" Height="34"/>
                                    </Grid>
                                    <TextBlock Name="TxtGameDirState" FontSize="11.5" Margin="2,6,0,0"/>
                                </StackPanel>
                            </Border>

                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14" Margin="0,0,0,12">
                                <StackPanel>
                                    <DockPanel Margin="0,0,0,10">
                                        <TextBlock Text="Profile &amp; recommendations" FontSize="13.5" FontWeight="SemiBold" VerticalAlignment="Center"/>
                                        <Button Name="BtnRecommend" DockPanel.Dock="Right" HorizontalAlignment="Right" Style="{StaticResource GlassBtn}" Content="Use recommended settings"/>
                                    </DockPanel>
                                    <TextBlock Name="TxtRecommendNote" FontSize="11.5" Foreground="#98A2B3" TextWrapping="Wrap" Margin="0,0,0,12"
                                               Text="Sets console profile, texture detail, upscaler, frame generation and low latency for your GPU."/>
                                    <Grid Margin="0,0,0,10">
                                        <Grid.ColumnDefinitions><ColumnDefinition Width="190"/><ColumnDefinition Width="*"/></Grid.ColumnDefinitions>
                                        <TextBlock Text="Console profile" VerticalAlignment="Center" Foreground="#DCE0E8" FontSize="12.5"/>
                                        <ComboBox Name="CmbConsole" Grid.Column="1"/>
                                    </Grid>
                                    <Grid>
                                        <Grid.ColumnDefinitions><ColumnDefinition Width="190"/><ColumnDefinition Width="*"/></Grid.ColumnDefinitions>
                                        <TextBlock Text="Menu language" VerticalAlignment="Center" Foreground="#DCE0E8" FontSize="12.5"/>
                                        <ComboBox Name="CmbLang" Grid.Column="1"/>
                                    </Grid>
                                </StackPanel>
                            </Border>

                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14">
                                <DockPanel>
                                    <StackPanel VerticalAlignment="Center">
                                        <TextBlock Text="Settings backup" FontSize="13.5" FontWeight="SemiBold"/>
                                        <TextBlock Text="Export or import options.ini, settings.ini, bindings.ini, and mods.ini." FontSize="11.5" Foreground="#98A2B3" Margin="0,2,0,0"/>
                                    </StackPanel>
                                    <StackPanel DockPanel.Dock="Right" Orientation="Horizontal" HorizontalAlignment="Right">
                                        <Button Name="BtnExport" Style="{StaticResource GlassBtn}" Content="Export..." Margin="0,0,8,0"/>
                                        <Button Name="BtnImport" Style="{StaticResource GlassBtn}" Content="Import..."/>
                                    </StackPanel>
                                </DockPanel>
                            </Border>
                        </StackPanel>
                    </ScrollViewer>

                    <!-- PAGE 1: GRAPHICS -->
                    <ScrollViewer Name="PageGraphics" VerticalScrollBarVisibility="Auto" Visibility="Collapsed">
                        <StackPanel Margin="0,0,8,0">
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14" Margin="0,0,0,12">
                                <StackPanel Name="PanelGfxScreen">
                                    <TextBlock Text="Display" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,10"/>
                                </StackPanel>
                            </Border>
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14" Margin="0,0,0,12">
                                <StackPanel Name="PanelGfxUpscale">
                                    <TextBlock Text="Upscaling &amp; frame generation" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,10"/>
                                    <TextBlock Name="TxtFgNote" FontSize="11.5" Foreground="#E4BE84" Margin="0,0,0,6" Visibility="Collapsed"/>
                                </StackPanel>
                            </Border>
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14">
                                <StackPanel Name="PanelGfxDetail">
                                    <TextBlock Text="Visual detail" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,10"/>
                                </StackPanel>
                            </Border>
                        </StackPanel>
                    </ScrollViewer>

                    <!-- PAGE 2: CONTROLS -->
                    <ScrollViewer Name="PageControls" VerticalScrollBarVisibility="Auto" Visibility="Collapsed">
                        <StackPanel Margin="0,0,8,0">
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14" Margin="0,0,0,12">
                                <StackPanel Name="PanelCtrlTop">
                                    <TextBlock Text="Input &amp; prompts" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,10"/>
                                </StackPanel>
                            </Border>
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14">
                                <StackPanel>
                                    <TextBlock Text="Key bindings (bindings.ini)" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,4"/>
                                    <TextBlock Name="TxtKeysNote" FontSize="11.5" Foreground="#98A2B3" TextWrapping="Wrap" Margin="0,0,0,10"/>
                                    <UniformGrid Name="GridKeys" Columns="2"/>
                                    <CheckBox Name="ChkOnlyKeys" Style="{StaticResource GlassToggle}" Content="Only use these keys (disable built-in extra bindings)" Margin="0,12,0,0"/>
                                </StackPanel>
                            </Border>
                        </StackPanel>
                    </ScrollViewer>

                    <!-- PAGE 3: MODS MANAGER -->
                    <Grid Name="PageMods" Visibility="Collapsed">
                        <Grid.RowDefinitions>
                            <RowDefinition Height="Auto"/>
                            <RowDefinition Height="*"/>
                            <RowDefinition Height="Auto"/>
                        </Grid.RowDefinitions>

                        <!-- Mods Header & Action Bar -->
                        <Border Grid.Row="0" CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="14,10" Margin="0,0,0,10">
                            <DockPanel>
                                <StackPanel VerticalAlignment="Center">
                                    <TextBlock Name="TxtModSummary" Text="0 installed mods" FontSize="13" FontWeight="SemiBold"/>
                                    <TextBlock Text="Top of the list has highest load priority. Changes save to mods.ini and show in F10 -> Mods." FontSize="11" Foreground="#98A2B3" Margin="0,2,0,0"/>
                                </StackPanel>
                                <StackPanel DockPanel.Dock="Right" Orientation="Horizontal" HorizontalAlignment="Right">
                                    <Button Name="BtnModUp" Style="{StaticResource GlassBtn}" Content="↑ Up" Padding="10,6" Margin="0,0,6,0"/>
                                    <Button Name="BtnModDown" Style="{StaticResource GlassBtn}" Content="↓ Down" Padding="10,6" Margin="0,0,8,0"/>
                                    <Button Name="BtnOpenMods" Style="{StaticResource GlassBtn}" Content="Open mods\" Padding="10,6" Margin="0,0,6,0"/>
                                    <Button Name="BtnRefreshMods" Style="{StaticResource GlassBtn}" Content="Refresh" Padding="10,6"/>
                                </StackPanel>
                            </DockPanel>
                        </Border>

                        <!-- Installed Mods List -->
                        <Border Grid.Row="1" CornerRadius="11" Background="#0CFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="8" Margin="0,0,0,10">
                            <Grid>
                                <ListBox Name="LstMods" Background="Transparent" BorderThickness="0" Foreground="#F2F4F8"
                                         ScrollViewer.HorizontalScrollBarVisibility="Disabled" HorizontalContentAlignment="Stretch">
                                    <ListBox.ItemContainerStyle>
                                        <Style TargetType="ListBoxItem">
                                            <Setter Property="HorizontalContentAlignment" Value="Stretch"/>
                                            <Setter Property="Padding" Value="0"/>
                                            <Setter Property="Margin" Value="0,2"/>
                                            <Setter Property="Background" Value="Transparent"/>
                                            <Setter Property="Template">
                                                <Setter.Value>
                                                    <ControlTemplate TargetType="ListBoxItem">
                                                        <Border x:Name="bd" CornerRadius="8" Background="#08FFFFFF" BorderBrush="#14FFFFFF" BorderThickness="1" Padding="10,8">
                                                            <ContentPresenter/>
                                                        </Border>
                                                        <ControlTemplate.Triggers>
                                                            <Trigger Property="IsMouseOver" Value="True">
                                                                <Setter TargetName="bd" Property="Background" Value="#14FFFFFF"/>
                                                            </Trigger>
                                                            <Trigger Property="IsSelected" Value="True">
                                                                <Setter TargetName="bd" Property="Background" Value="#20FFFFFF"/>
                                                                <Setter TargetName="bd" Property="BorderBrush" Value="#3EFFFFFF"/>
                                                            </Trigger>
                                                        </ControlTemplate.Triggers>
                                                    </ControlTemplate>
                                                </Setter.Value>
                                            </Setter>
                                        </Style>
                                    </ListBox.ItemContainerStyle>
                                </ListBox>
                                <TextBlock Name="TxtModsEmpty" Text="No mods installed yet. Click 'Open mods\' and drop .dll / .asi files (e.g. Meritline Achievements.dll) there."
                                           Foreground="#8C96A8" FontSize="12.5" TextWrapping="Wrap" TextAlignment="Center"
                                           HorizontalAlignment="Center" VerticalAlignment="Center" Margin="32" Visibility="Collapsed"/>
                            </Grid>
                        </Border>

                        <!-- Conflicts & Diagnostics Card -->
                        <Border Grid.Row="2" CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="14,10" MaxHeight="130">
                            <ScrollViewer VerticalScrollBarVisibility="Auto">
                                <StackPanel>
                                    <TextBlock Name="TxtConflictHeader" Text="Conflict check: Clean" FontSize="12.5" FontWeight="SemiBold" Foreground="#A4D6B8"/>
                                    <TextBlock Name="TxtConflictList" FontSize="11.5" Foreground="#D8B886" TextWrapping="Wrap" Margin="0,4,0,0" Visibility="Collapsed"/>
                                </StackPanel>
                            </ScrollViewer>
                        </Border>
                    </Grid>

                    <!-- PAGE 4: PROBLEMS -->
                    <ScrollViewer Name="PageProblems" VerticalScrollBarVisibility="Auto" Visibility="Collapsed">
                        <StackPanel Margin="0,0,8,0">
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14" Margin="0,0,0,12">
                                <StackPanel Name="PanelProbCommon">
                                    <TextBlock Text="Common fixes (options.ini)" FontSize="13.5" FontWeight="SemiBold" Margin="0,0,0,10"/>
                                </StackPanel>
                            </Border>
                            <Border CornerRadius="11" Background="#0DFFFFFF" BorderBrush="#1CFFFFFF" BorderThickness="1" Padding="16,14">
                                <StackPanel Name="PanelProbExpert">
                                    <DockPanel Margin="0,0,0,10">
                                        <TextBlock Text="Expert switches" FontSize="13.5" FontWeight="SemiBold" VerticalAlignment="Center"/>
                                        <Button Name="BtnResetProblems" DockPanel.Dock="Right" HorizontalAlignment="Right" Style="{StaticResource GlassBtn}" Content="Reset fixes to default"/>
                                    </DockPanel>
                                </StackPanel>
                            </Border>
                        </StackPanel>
                    </ScrollViewer>
                </Grid>

                <!-- Bottom Glass Action Footer -->
                <Border Grid.Row="2" Background="#3406070B" BorderBrush="#18FFFFFF" BorderThickness="0,1,0,0" Padding="24,0">
                    <Grid>
                        <Grid.ColumnDefinitions>
                            <ColumnDefinition Width="*"/>
                            <ColumnDefinition Width="Auto"/>
                        </Grid.ColumnDefinitions>
                        <TextBlock Name="TxtSummary" Grid.Column="0" FontSize="11.5" Foreground="#A6B0C2" VerticalAlignment="Center" TextWrapping="Wrap" Margin="0,0,14,0"/>
                        <StackPanel Grid.Column="1" Orientation="Horizontal" VerticalAlignment="Center">
                            <Button Name="BtnSave" Style="{StaticResource GlassBtn}" Content="Save" Width="88" Height="36" Margin="0,0,8,0"/>
                            <Button Name="BtnStart" Style="{StaticResource PrimaryBtn}" Content="Start Game" Width="126" Height="36"/>
                        </StackPanel>
                    </Grid>
                </Border>
            </Grid>
        </Grid>
    </Border>
</Window>
'@

$reader = New-Object System.Xml.XmlNodeReader $xaml
$win = [Windows.Markup.XamlReader]::Load($reader)

# Wire transparent Aetos logo & icon + Windows 11 DWM Acrylic glass on SourceInitialized
if (Test-Path $logoPngPath) {
    $bmp = New-Object System.Windows.Media.Imaging.BitmapImage
    $bmp.BeginInit()
    $bmp.UriSource = New-Object Uri($logoPngPath, [UriKind]::Absolute)
    $bmp.CacheOption = [System.Windows.Media.Imaging.BitmapCacheOption]::OnLoad
    $bmp.EndInit()
    $win.FindName('LogoImg').Source = $bmp
}
if (Test-Path $logoIcoPath) {
    $win.Icon = [Windows.Media.Imaging.BitmapFrame]::Create((New-Object Uri($logoIcoPath, [UriKind]::Absolute)))
}
$win.Add_SourceInitialized({
    $hwnd = (New-Object System.Windows.Interop.WindowInteropHelper($win)).Handle
    [AetosLauncher.Native]::EnableGlass($hwnd)
})

# Window dragging & min/close buttons
$dragAction = { if ($_.ChangedButton -eq 'Left') { try { $win.DragMove() } catch {} } }
$win.FindName('DragTop').Add_MouseDown($dragAction)
$win.FindName('DragSidebar').Add_MouseDown($dragAction)
$win.FindName('BtnMin').Add_Click({ $win.WindowState = 'Minimized' })
$win.FindName('BtnClose').Add_Click({ $win.Close() })

# Helper to add labeled ComboBox rows inside WPF StackPanels
function Add-WpfChoice([System.Windows.Controls.StackPanel]$panel, [string]$label, [object[]]$items, [int]$selected, [string]$tipText) {
    $row = New-Object System.Windows.Controls.Grid
    $row.Margin = New-Object System.Windows.Thickness(0, 0, 0, 9)
    $c1 = New-Object System.Windows.Controls.ColumnDefinition; $c1.Width = New-Object System.Windows.GridLength(210)
    $c2 = New-Object System.Windows.Controls.ColumnDefinition; $c2.Width = New-Object System.Windows.GridLength(1, [System.Windows.GridUnitType]::Star)
    $row.ColumnDefinitions.Add($c1); $row.ColumnDefinitions.Add($c2)

    $lbl = New-Object System.Windows.Controls.TextBlock
    $lbl.Text = $label
    $lbl.VerticalAlignment = 'Center'
    $lbl.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#DCE0E8')
    $lbl.FontSize = 12.5
    if ($tipText) { $lbl.ToolTip = $tipText }
    [System.Windows.Controls.Grid]::SetColumn($lbl, 0)

    $cmb = New-Object System.Windows.Controls.ComboBox
    foreach ($i in $items) { [void]$cmb.Items.Add($i[0]) }
    $cmb.SelectedIndex = [Math]::Max(0, $selected)
    if ($tipText) { $cmb.ToolTip = $tipText }
    [System.Windows.Controls.Grid]::SetColumn($cmb, 1)

    [void]$row.Children.Add($lbl)
    [void]$row.Children.Add($cmb)
    [void]$panel.Children.Add($row)
    $cmb
}

# --- Populate Start page ---
$txtGpu = $win.FindName('TxtGpuInfo')
$txtGpu.Text = "$gpu" + $(if ($vramGb) { " · $vramGb GB VRAM" } else { '' }) + $(if ($driver) { " · Driver $driver" } else { '' })
$txtWarn = $win.FindName('TxtHardwareWarn')
if ($gpu -match 'RX\s*5\d{3}|RX\s*[45]\d0\b|Vega|GTX\s*1\d{3}') {
    $txtWarn.Text = "$gpu lacks mesh shaders required to draw the game world."
    $txtWarn.Visibility = 'Visible'
}

$txtGameDir = $win.FindName('TxtGameDir')
$txtGameDirState = $win.FindName('TxtGameDirState')
function Show-GameDir {
    $dir = if (Test-Path $gameDirFile) { (Get-Content $gameDirFile -TotalCount 1).Trim() } else { '' }
    $txtGameDir.Text = $dir
    if ($dir -and (Test-Path (Join-Path $dir 'game_scarlett_master.exe'))) {
        $txtGameDirState.Text = 'Found: game_scarlett_master.exe verified.'
        $txtGameDirState.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#A4D6B8')
    } else {
        $txtGameDirState.Text = 'Not set: click Browse and choose the folder containing game_scarlett_master.exe.'
        $txtGameDirState.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#E4BE84')
    }
}
$win.FindName('BtnBrowse').Add_Click({
    $pick = New-Object System.Windows.Forms.FolderBrowserDialog
    $pick.Description = 'Select game folder containing game_scarlett_master.exe'
    if ($pick.ShowDialog() -eq 'OK') {
        if (Test-Path (Join-Path $pick.SelectedPath 'game_scarlett_master.exe')) {
            [IO.File]::WriteAllText($gameDirFile, $pick.SelectedPath, $utf8NoBom)
        } else {
            [System.Windows.MessageBox]::Show('game_scarlett_master.exe was not found in that folder.', 'Aetos') | Out-Null
        }
        Show-GameDir
    }
})
Show-GameDir

$cConsole = $win.FindName('CmbConsole')
foreach ($i in $consoles) { [void]$cConsole.Items.Add($i[0]) }
$cConsole.SelectedIndex = Index-Of $consoles $console

$cLang = $win.FindName('CmbLang')
foreach ($i in $languages) { [void]$cLang.Items.Add($i[0]) }
$cLang.SelectedIndex = Index-Of $languages ($(if ($gameSet.ContainsKey('language')) { $gameSet['language'] } else { 'default' }))

# --- Populate Graphics page ---
$pScreen  = $win.FindName('PanelGfxScreen')
$pUpscale = $win.FindName('PanelGfxUpscale')
$pDetail  = $win.FindName('PanelGfxDetail')
$cRes      = Add-WpfChoice $pScreen  'Resolution'        $resolutions (Index-Of $resolutions (Get-Set 'resolution' 'default')) 'Output resolution (supports 16:9, 21:9, 32:9).'
$cDisplay  = Add-WpfChoice $pScreen  'Display mode'      $displays    (Index-Of $displays (Get-Set 'borderless' 'off')) 'Borderless fullscreen covers the monitor while allowing Alt+Tab.'
$cRate     = Add-WpfChoice $pScreen  'Frame-rate cap'    $rates       (Index-Of $rates (Get-Set 'frame_rate' '60')) 'Base title frame cap before frame generation.'
$cUp       = Add-WpfChoice $pUpscale 'Upscaler'          $upscalers   (Index-Of $upscalers $upNow) 'FSR or DLSS required for frame generation.'
$cMode     = Add-WpfChoice $pUpscale 'Upscaler quality'  $modes       (Index-Of $modes (Get-Set 'upscaler_mode' 'balanced')) 'Internal render scale quality.'
$cSharp    = Add-WpfChoice $pUpscale 'Sharpening'        $sharps      (Index-Of $sharps (Get-Set 'upscaler_sharpening' 'off')) 'Upscaler sharpening strength.'
$cFrameGen = Add-WpfChoice $pUpscale 'Frame generation'  $fgs         (Index-Of $fgs $fgNow) 'Intel XeSS MFG (2x-6x on AMD/NVIDIA/Intel), FSR FG, or DLSS FG. Live-configurable in F10.'
$cLag      = Add-WpfChoice $pUpscale 'Low latency'       $lowLags     (Index-Of $lowLags $lagNow) 'AMD Anti-Lag 2 or NVIDIA Reflex.'
$cTex      = Add-WpfChoice $pDetail  'Texture detail'    $textures    (Index-Of $textures (Get-Set 'texture_detail' 'full')) 'Lower only on 8 GB VRAM cards.'
$cBlur     = Add-WpfChoice $pDetail  'Motion blur'       $blurs       (Index-Of $blurs ($(if ($gameSet.ContainsKey('motion_blur')) { $gameSet['motion_blur'] } else { 'default' }))) 'Camera motion blur.'

# --- Populate Controls page ---
$pCtrlTop = $win.FindName('PanelCtrlTop')
$cMouse   = Add-WpfChoice $pCtrlTop 'Mouse & keyboard' $mouseChoices (Index-Of $mouseChoices $mouseNow) '1:1 mouse camera + custom key bindings.'
$cPrompts = Add-WpfChoice $pCtrlTop 'Button prompts'   $prompts      (Index-Of $prompts (Get-Opt 'prompts' 'auto')) 'On-screen controller or keyboard prompts.'
$cFirst   = Add-WpfChoice $pCtrlTop 'First-person view' $firsts      (Index-Of $firsts (Get-Set 'first_person' 'off')) 'Play from first-person camera.'

$bindLines = [System.Collections.Generic.List[string]]::new()
if (Test-Path $bindFile) { $bindLines.AddRange([string[]]@(Get-Content $bindFile)) }
$keyNamesMap = [ordered]@{
    MoveUp='Move forward'; MoveDown='Move back'; MoveLeft='Move left'; MoveRight='Move right'
    RT='RT (right trigger)'; LT='LT (left trigger)'; A='A button'; B='B button'; X='X button'; Y='Y button'
    LB='LB (left bumper)'; RB='RB (right bumper)'; LS='Left stick click'; RS='Right stick click'
    Menu='Menu button'; View='View button (map)'; DpadUp='D-pad up'; DpadDown='D-pad down'; DpadLeft='D-pad left'; DpadRight='D-pad right'
    LookUp='Right stick up'; LookDown='Right stick down'; LookLeft='Right stick left'; LookRight='Right stick right'
}
$gridKeys = $win.FindName('GridKeys')
$keyBoxes = @{}
foreach ($k in $keyNamesMap.Keys) {
    $cur = ''
    foreach ($line in $bindLines) { if ($line -match "^\s*$k\s*=\s*(.*?)\s*(#.*)?$") { $cur = $Matches[1]; break } }
    $g = New-Object System.Windows.Controls.Grid
    $g.Margin = New-Object System.Windows.Thickness(0, 0, 12, 6)
    $col1 = New-Object System.Windows.Controls.ColumnDefinition; $col1.Width = New-Object System.Windows.GridLength(136)
    $col2 = New-Object System.Windows.Controls.ColumnDefinition; $col2.Width = New-Object System.Windows.GridLength(1, [System.Windows.GridUnitType]::Star)
    $g.ColumnDefinitions.Add($col1); $g.ColumnDefinitions.Add($col2)
    $l = New-Object System.Windows.Controls.TextBlock; $l.Text = $keyNamesMap[$k]; $l.VerticalAlignment = 'Center'; $l.FontSize = 11.5; $l.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#C8CFD9')
    $tb = New-Object System.Windows.Controls.TextBox; $tb.Text = $cur; $tb.Height = 30; $tb.FontSize = 11.5
    [System.Windows.Controls.Grid]::SetColumn($l, 0); [System.Windows.Controls.Grid]::SetColumn($tb, 1)
    [void]$g.Children.Add($l); [void]$g.Children.Add($tb)
    [void]$gridKeys.Children.Add($g)
    $keyBoxes[$k] = $tb
}
$chkOnlyKeys = $win.FindName('ChkOnlyKeys')
$chkOnlyKeys.IsChecked = (Get-Opt 'bindings_only' 'off') -eq 'on'

# --- Populate Problems page ---
$pProbCommon = $win.FindName('PanelProbCommon')
$pProbExpert = $win.FindName('PanelProbExpert')
$cWait    = Add-WpfChoice $pProbCommon 'Pipeline wait'          $waits      (Index-Of $waits (Get-Opt 'pipeline_wait' 'full')) 'Max ms per frame waiting on new pipelines.'
$cHold    = Add-WpfChoice $pProbCommon 'Start waits for'        $holds      (Index-Of $holds (Get-Opt 'pipeline_hold' 'all')) 'Wait for all shaders or previously drawn pipelines.'
$cCores   = Add-WpfChoice $pProbCommon 'CPU cores'              $cores      (Index-Of $cores (Get-Opt 'cpu_cores' 'fast')) 'Thread affinity policy.'
$cProxy   = Add-WpfChoice $pProbCommon 'FSR FG pacing'          $proxies    (Index-Of $proxies (Get-Opt 'fg_proxy' 'off')) 'AMD swap chain proxy pacing for FSR FG.'
$cHud     = Add-WpfChoice $pProbCommon 'HUD in frame gen'       $huds       (Index-Of $huds (Get-Opt 'fg_hudless' 'on')) 'Keep HUD outside frame interpolation.'
$cTaa     = Add-WpfChoice $pProbCommon 'Game anti-aliasing'     $taa        (Index-Of $taa (Get-Opt 'game_taa' 'auto')) 'Bypass title TAA when FSR/DLSS is active.'
$cDebug   = Add-WpfChoice $pProbCommon 'GPU crash data'         $debugOpts  (Index-Of $debugOpts (Get-Opt 'gpu_debug' 'on')) 'Write crash diagnostics to logs.'
$cHeap    = Add-WpfChoice $pProbExpert 'AMD crash fix'          $heapOpts   (Index-Of $heapOpts (Get-Opt 'heap_first_lane' 'default')) 'Keep Auto unless testing.'
$cFgVer   = Add-WpfChoice $pProbExpert 'FSR FG version'         $fgVerOpts  (Index-Of $fgVerOpts (Get-Opt 'fsr_fg_version' 'default')) 'Select FSR FG provider version.'
$cThreads = Add-WpfChoice $pProbExpert 'Shader build threads'   $threadOpts (Index-Of $threadOpts (Get-Opt 'compile_threads' 'max')) 'CPU threads for initial shader compilation.'
$cWave    = Add-WpfChoice $pProbExpert 'Shader wave width'      $waveOpts   (Index-Of $waveOpts (Get-Opt 'wave_lanes' 'default')) 'Keep Auto unless testing.'

function Reset-Problems {
    $cWait.SelectedIndex = Index-Of $waits 'full'; $cHold.SelectedIndex = Index-Of $holds 'all'
    $cCores.SelectedIndex = Index-Of $cores 'fast'; $cProxy.SelectedIndex = Index-Of $proxies 'off'
    $cTaa.SelectedIndex = Index-Of $taa 'auto'; $cDebug.SelectedIndex = Index-Of $debugOpts 'on'; $cHud.SelectedIndex = Index-Of $huds 'on'
    $cHeap.SelectedIndex = Index-Of $heapOpts 'default'; $cFgVer.SelectedIndex = Index-Of $fgVerOpts 'default'
    $cThreads.SelectedIndex = Index-Of $threadOpts 'max'; $cWave.SelectedIndex = Index-Of $waveOpts 'default'
}
$win.FindName('BtnResetProblems').Add_Click({ Reset-Problems })

# --- Populate & Manage Mods Tab ---
$lstMods           = $win.FindName('LstMods')
$txtModsEmpty      = $win.FindName('TxtModsEmpty')
$txtModSummary     = $win.FindName('TxtModSummary')
$txtConflictHeader = $win.FindName('TxtConflictHeader')
$txtConflictList   = $win.FindName('TxtConflictList')
$script:modItems   = [System.Collections.Generic.List[object]]::new()

function Render-ModsUi([int]$selectIdx = -1) {
    $scan = Discover-Mods
    $script:modItems = $scan.Entries
    $conflicts = $scan.Conflicts
    $lstMods.Items.Clear()

    $enabledCount = @($script:modItems | Where-Object { $_.Enabled }).Count
    $txtModSummary.Text = "$($script:modItems.Count) installed · $enabledCount enabled · $($conflicts.Count) conflict(s)"
    $txtModsEmpty.Visibility = if ($script:modItems.Count -eq 0) { 'Visible' } else { 'Collapsed' }

    if ($conflicts.Count -eq 0) {
        $txtConflictHeader.Text = 'Conflict check: Clean (no overlaps or errors detected)'
        $txtConflictHeader.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#A4D6B8')
        $txtConflictList.Visibility = 'Collapsed'
    } else {
        $txtConflictHeader.Text = "Conflicts detected ($($conflicts.Count)):"
        $txtConflictHeader.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#E4BE84')
        $txtConflictList.Text = ($conflicts | ForEach-Object { "• $_" }) -join "`n"
        $txtConflictList.Visibility = 'Visible'
    }

    foreach ($m in $script:modItems) {
        $row = New-Object System.Windows.Controls.Grid
        $colPrio = New-Object System.Windows.Controls.ColumnDefinition; $colPrio.Width = New-Object System.Windows.GridLength(40)
        $colChk  = New-Object System.Windows.Controls.ColumnDefinition; $colChk.Width  = New-Object System.Windows.GridLength(52)
        $colInfo = New-Object System.Windows.Controls.ColumnDefinition; $colInfo.Width = New-Object System.Windows.GridLength(1, [System.Windows.GridUnitType]::Star)
        $colTag  = New-Object System.Windows.Controls.ColumnDefinition; $colTag.Width  = [System.Windows.GridLength]::Auto
        $row.ColumnDefinitions.Add($colPrio); $row.ColumnDefinitions.Add($colChk)
        $row.ColumnDefinitions.Add($colInfo); $row.ColumnDefinitions.Add($colTag)

        $prioTxt = New-Object System.Windows.Controls.TextBlock
        $prioTxt.Text = $m.PriorityLabel; $prioTxt.FontSize = 12; $prioTxt.FontWeight = 'SemiBold'
        $prioTxt.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#9BA4B5')
        $prioTxt.VerticalAlignment = 'Center'
        [System.Windows.Controls.Grid]::SetColumn($prioTxt, 0)

        $chk = New-Object System.Windows.Controls.CheckBox
        $chk.Style = $win.FindResource('GlassToggle')
        $chk.IsChecked = $m.Enabled
        $chk.Tag = $m.FileName
        $chk.VerticalAlignment = 'Center'
        $handler = {
            param($sender, $e)
            $fn = $sender.Tag
            foreach ($entry in $script:modItems) {
                if ($entry.FileName -eq $fn) { $entry.Enabled = [bool]$sender.IsChecked; break }
            }
            Save-ModsConfig $script:modItems
            $sel = $lstMods.SelectedIndex
            Render-ModsUi $sel
            Update-Summary
        }
        $chk.Add_Checked($handler)
        $chk.Add_Unchecked($handler)
        [System.Windows.Controls.Grid]::SetColumn($chk, 1)

        $infoPanel = New-Object System.Windows.Controls.StackPanel
        $infoPanel.VerticalAlignment = 'Center'
        $nameTxt = New-Object System.Windows.Controls.TextBlock
        $nameTxt.Text = $m.FileName; $nameTxt.FontSize = 13; $nameTxt.FontWeight = 'SemiBold'
        $nameTxt.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString($(if ($m.Enabled) { '#F6F8FC' } else { '#8E96A4' }))
        $subTxt = New-Object System.Windows.Controls.TextBlock
        $subTxt.Text = "$($m.KindLabel)  ·  $($m.FolderLabel)"; $subTxt.FontSize = 11
        $subTxt.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#8A94A6')
        [void]$infoPanel.Children.Add($nameTxt); [void]$infoPanel.Children.Add($subTxt)
        [System.Windows.Controls.Grid]::SetColumn($infoPanel, 2)

        $badge = New-Object System.Windows.Controls.Border
        $badge.CornerRadius = New-Object System.Windows.CornerRadius(6)
        $badge.Padding = New-Object System.Windows.Thickness(8, 3, 8, 3)
        $badge.VerticalAlignment = 'Center'
        $badgeTxt = New-Object System.Windows.Controls.TextBlock; $badgeTxt.FontSize = 11; $badgeTxt.FontWeight = 'SemiBold'
        if ($m.ConflictCount -gt 0) {
            $badge.Background = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#28E4BE84')
            $badgeTxt.Text = $m.ConflictBadge
            $badgeTxt.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#E8C68E')
        } elseif ($m.Enabled) {
            $badge.Background = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#22A4D6B8')
            $badgeTxt.Text = 'Enabled'
            $badgeTxt.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#A4D6B8')
        } else {
            $badge.Background = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#14FFFFFF')
            $badgeTxt.Text = 'Disabled'
            $badgeTxt.Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#9AA2B0')
        }
        $badge.Child = $badgeTxt
        [System.Windows.Controls.Grid]::SetColumn($badge, 3)

        [void]$row.Children.Add($prioTxt); [void]$row.Children.Add($chk)
        [void]$row.Children.Add($infoPanel); [void]$row.Children.Add($badge)
        [void]$lstMods.Items.Add($row)
    }

    if ($selectIdx -ge 0 -and $selectIdx -lt $lstMods.Items.Count) {
        $lstMods.SelectedIndex = $selectIdx
    }
}

$win.FindName('BtnModUp').Add_Click({
    $i = $lstMods.SelectedIndex
    if ($i -le 0 -or $i -ge $script:modItems.Count) { return }
    $tmp = $script:modItems[$i - 1]
    $script:modItems[$i - 1] = $script:modItems[$i]
    $script:modItems[$i] = $tmp
    Save-ModsConfig $script:modItems
    Render-ModsUi ($i - 1)
    Update-Summary
})
$win.FindName('BtnModDown').Add_Click({
    $i = $lstMods.SelectedIndex
    if ($i -lt 0 -or $i -ge ($script:modItems.Count - 1)) { return }
    $tmp = $script:modItems[$i + 1]
    $script:modItems[$i + 1] = $script:modItems[$i]
    $script:modItems[$i] = $tmp
    Save-ModsConfig $script:modItems
    Render-ModsUi ($i + 1)
    Update-Summary
})
$win.FindName('BtnOpenMods').Add_Click({
    New-Item -ItemType Directory -Force $rootModsDir | Out-Null
    Start-Process explorer.exe $rootModsDir
})
$win.FindName('BtnRefreshMods').Add_Click({ Render-ModsUi $lstMods.SelectedIndex; Update-Summary })

# --- Tab Switching ---
$pages = @(
    @{ Radio = $win.FindName('TabStart');    Panel = $win.FindName('PageStart');    Title = 'Start' },
    @{ Radio = $win.FindName('TabGraphics'); Panel = $win.FindName('PageGraphics'); Title = 'Graphics' },
    @{ Radio = $win.FindName('TabControls'); Panel = $win.FindName('PageControls'); Title = 'Controls' },
    @{ Radio = $win.FindName('TabMods');     Panel = $win.FindName('PageMods');     Title = 'Mods' },
    @{ Radio = $win.FindName('TabProblems'); Panel = $win.FindName('PageProblems'); Title = 'Problems' }
)
$lblTitle = $win.FindName('PageTitle')
function Select-Tab([int]$idx) {
    for ($i = 0; $i -lt $pages.Count; $i++) {
        $active = ($i -eq $idx)
        $pages[$i].Panel.Visibility = if ($active) { 'Visible' } else { 'Collapsed' }
        $pages[$i].Radio.IsChecked = $active
        if ($active) { $lblTitle.Text = $pages[$i].Title }
    }
    if ($idx -eq 3) { Render-ModsUi $lstMods.SelectedIndex }
}
for ($i = 0; $i -lt $pages.Count; $i++) {
    $idx = $i
    $pages[$i].Radio.Add_Checked({ Select-Tab $idx }.GetNewClosure())
}

# --- Sync & Summary ---
$txtSummary = $win.FindName('TxtSummary')
$txtFgNote  = $win.FindName('TxtFgNote')
$txtKeysNote = $win.FindName('TxtKeysNote')
$script:syncing = $false

function Update-Summary {
    $c = if ($consoles[$cConsole.SelectedIndex][1] -eq 's') { 'Series S' } else { 'Series X' }
    $res = $resolutions[$cRes.SelectedIndex][1]; if ($res -eq 'default') { $res = 'default res' }
    $disp = if ($displays[$cDisplay.SelectedIndex][1] -eq 'on') { 'borderless' } else { 'windowed' }
    $up = $upscalers[$cUp.SelectedIndex][1]
    $upText = if ($up -eq 'off') { 'native upscaling' } else { $up.ToUpper() + ' ' + $modes[$cMode.SelectedIndex][1] }
    $f = $fgs[$cFrameGen.SelectedIndex][1]
    $fgText = if ($f -eq 'off') { 'FG off' } else { ($f -replace '^(xess|fsr|dlss)(\d)$', '$1 $2x').Replace('xess', 'XeSS').Replace('fsr', 'FSR').Replace('dlss', 'DLSS') }
    $mk = if ($mouseChoices[$cMouse.SelectedIndex][1] -eq 'on') { 'KBM' } else { 'gamepad' }
    $enMods = @($script:modItems | Where-Object { $_.Enabled }).Count
    $txtSummary.Text = "$c · $res ($disp) · $upText · $fgText · $($rates[$cRate.SelectedIndex][1]) fps · $mk · $enMods mod(s)"
}

function Sync-Picture([string]$changed) {
    if ($script:syncing) { return }
    $script:syncing = $true
    try {
        $f  = $fgs[$cFrameGen.SelectedIndex][1]
        $up = $upscalers[$cUp.SelectedIndex][1]
        $txtFgNote.Visibility = 'Collapsed'
        if ($f -ne 'off' -and $up -eq 'off') {
            if ($changed -eq 'upscaler') {
                $cFrameGen.SelectedIndex = Index-Of $fgs 'off'
                $txtFgNote.Text = 'Frame generation disabled: requires FSR or DLSS.'
                $txtFgNote.Visibility = 'Visible'
            } else {
                $want = if ($f -like 'dlss*') { 'dlss' } elseif ($f -like 'fsr*') { 'fsr' } else { $ownUpscaler }
                $cUp.SelectedIndex = Index-Of $upscalers $want
                $txtFgNote.Text = "Upscaler set to $($upscalers[$cUp.SelectedIndex][0]): required by frame generation."
                $txtFgNote.Visibility = 'Visible'
            }
        }
        $up = $upscalers[$cUp.SelectedIndex][1]
        $f  = $fgs[$cFrameGen.SelectedIndex][1]
        $cMode.IsEnabled  = ($up -ne 'off')
        $cSharp.IsEnabled = ($up -ne 'off')
        $cProxy.IsEnabled = ($f -like 'fsr*')
        $cFgVer.IsEnabled = ($f -like 'fsr*')
        $on = $mouseChoices[$cMouse.SelectedIndex][1] -eq 'on'
        foreach ($b in $keyBoxes.Values) { $b.IsEnabled = $on }
        $chkOnlyKeys.IsEnabled = $on
        $txtKeysNote.Text = if ($on) {
            'Separate multiple keys with commas (letters, digits, Space, Enter, Esc, Tab, Shift, Ctrl, Alt, Mouse1-Mouse5). Empty uses defaults.'
        } else {
            'Enable "Mouse & keyboard" above to activate custom key bindings.'
        }
        Update-Summary
    } finally { $script:syncing = $false }
}

$cUp.Add_SelectionChanged({ Sync-Picture 'upscaler' })
$cFrameGen.Add_SelectionChanged({ Sync-Picture 'framegen' })
$cMouse.Add_SelectionChanged({ Sync-Picture 'mouse' })
foreach ($c in @($cConsole, $cRes, $cDisplay, $cRate, $cMode, $cProxy)) { $c.Add_SelectionChanged({ Update-Summary }) }

function Set-Recommended {
    $x = ($vramGb -eq 0) -or ($vramGb -ge 11)
    $cConsole.SelectedIndex = Index-Of $consoles $(if ($x) { 'x' } else { 's' })
    $cTex.SelectedIndex     = Index-Of $textures $(if ($vramGb -gt 0 -and $vramGb -le 8) { '1 level down' } else { 'full' })
    $cUp.SelectedIndex      = Index-Of $upscalers $ownUpscaler
    $cMode.SelectedIndex    = Index-Of $modes 'balanced'
    $fgRec = if ($isNvidia) { 'dlss2' } elseif ($vramGb -eq 0 -or $vramGb -ge 11) { 'xess2' } else { 'off' }
    $cFrameGen.SelectedIndex = Index-Of $fgs $fgRec
    $cLag.SelectedIndex     = Index-Of $lowLags $lagDefault
    $cRate.SelectedIndex    = Index-Of $rates '60'
    Reset-Problems
    Sync-Picture 'framegen'
    $win.FindName('TxtRecommendNote').Text = "Recommended preset applied for $gpu. Click Save or Start Game to persist."
    $win.FindName('TxtRecommendNote').Foreground = [System.Windows.Media.BrushConverter]::new().ConvertFromString('#A4D6B8')
}
$win.FindName('BtnRecommend').Add_Click({ Set-Recommended })

# --- Save logic ---
$validKeyRegex = '^([A-Za-z0-9]|Space|Enter|Esc|Tab|Shift|Ctrl|Alt|Backspace|Up|Down|Left|Right|Mouse[1-5])$'
function Save-Keys {
    if (-not (Test-Path $bindFile) -and -not (@($keyBoxes.Values | Where-Object { $_.Text.Trim() }).Count)) { return }
    foreach ($k in $keyBoxes.Keys) {
        $keys = @($keyBoxes[$k].Text -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        $bad = @($keys | Where-Object { $_ -notmatch $validKeyRegex })
        if ($bad.Count) { throw "$($keyNamesMap[$k]): invalid key(s): $($bad -join ', ')" }
        $set = "$k = " + ($keys -join ', ')
        $at = -1
        for ($j = 0; $j -lt $bindLines.Count; $j++) { if ($bindLines[$j] -match "^\s*$k\s*=") { $at = $j; break } }
        if ($keys.Count -eq 0) { if ($at -ge 0) { $bindLines.RemoveAt($at) }; continue }
        if ($at -ge 0) { $bindLines[$at] = $set } else { $bindLines.Add($set) }
    }
    [IO.File]::WriteAllLines($bindFile, [string[]]$bindLines, $utf8NoBom)
}

function Save-Choices {
    try { Save-Keys } catch { [System.Windows.MessageBox]::Show("Controls: $($_.Exception.Message)", 'Aetos') | Out-Null }
    if ($script:modItems.Count -gt 0 -or (Test-Path $modsIniFile)) { Save-ModsConfig $script:modItems }
    $fgPick = $fgs[$cFrameGen.SelectedIndex][1]
    $values = [ordered]@{
        heap_first_lane = $heapOpts[$cHeap.SelectedIndex][1]
        wave_lanes      = $waveOpts[$cWave.SelectedIndex][1]
        fsr_fg_version  = $fgVerOpts[$cFgVer.SelectedIndex][1]
        gpu_debug       = $debugOpts[$cDebug.SelectedIndex][1]
        pipeline_wait   = $waits[$cWait.SelectedIndex][1]
        cpu_cores       = $cores[$cCores.SelectedIndex][1]
        compile_threads = $threadOpts[$cThreads.SelectedIndex][1]
        pipeline_hold   = $holds[$cHold.SelectedIndex][1]
        fg_proxy        = $proxies[$cProxy.SelectedIndex][1]
        xess_fg         = $(if ($fgPick -match '^xess([2-6])$') { $Matches[1] } else { 'off' })
        game_taa        = $taa[$cTaa.SelectedIndex][1]
        fg_hudless      = $huds[$cHud.SelectedIndex][1]
        bindings_only   = $(if ($chkOnlyKeys.IsChecked) { 'on' } else { 'off' })
        prompts         = $prompts[$cPrompts.SelectedIndex][1]
        frame_rate      = 'default'
        darner_mouse    = 'default'
        antilag2        = 'menu'
    }
    Write-Options $values
    $up = $upscalers[$cUp.SelectedIndex][1]
    if ($fgPick -ne 'off' -and $up -eq 'off') { $up = $ownUpscaler }
    $lag = $lowLags[$cLag.SelectedIndex][1]
    $game = [ordered]@{
        resolution          = $resolutions[$cRes.SelectedIndex][1]
        borderless          = $displays[$cDisplay.SelectedIndex][1]
        frame_rate          = $rates[$cRate.SelectedIndex][1]
        upscaler            = $up
        upscaler_mode       = $modes[$cMode.SelectedIndex][1]
        upscaler_sharpening = $sharps[$cSharp.SelectedIndex][1]
        frame_generation    = $(if ($fgPick -match '^(xess|fsr|dlss)([2-6])$') { $Matches[2] + 'x' } else { 'off' })
        frame_generator     = $(if ($fgPick -like 'xess*') { 'xess' } elseif ($fgPick -like 'dlss*') { 'dlss' } else { 'fsr' })
        antilag2            = $(if ($lag -eq 'antilag2') { 'on' } else { 'off' })
        reflex              = $(if ($lag -eq 'reflex') { 'on' } elseif ($lag -eq 'boost') { 'boost' } else { 'off' })
        texture_detail      = $textures[$cTex.SelectedIndex][1]
        motion_blur         = $blurs[$cBlur.SelectedIndex][1]
        first_person        = $firsts[$cFirst.SelectedIndex][1]
        darner_mouse        = $mouseChoices[$cMouse.SelectedIndex][1]
        language            = $languages[$cLang.SelectedIndex][1]
    }
    Write-Settings $game
    [IO.File]::WriteAllText($stateFile, $consoles[$cConsole.SelectedIndex][1], [System.Text.Encoding]::ASCII)
}

# --- Export / Import Settings ---
$backupFiles = @('options.ini', 'bindings.ini', 'launcher.ini', 'mods.ini', 'data\7952987A\settings.ini')
function Export-SettingsZip([string]$zipPath) {
    if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
    $zip = [IO.Compression.ZipFile]::Open($zipPath, 'Create')
    try {
        foreach ($f in $backupFiles) {
            $full = Join-Path $Root $f
            if (Test-Path $full) { [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $full, $f.Replace('\', '/')) }
        }
    } finally { $zip.Dispose() }
}
$win.FindName('BtnExport').Add_Click({
    Save-Choices
    $dlg = New-Object System.Windows.Forms.SaveFileDialog
    $dlg.Filter = 'Aetos settings (*.zip)|*.zip'
    $dlg.FileName = 'aetos-settings-' + (Get-Date -Format 'yyyyMMdd') + '.zip'
    if ($dlg.ShowDialog() -ne 'OK') { return }
    try { Export-SettingsZip $dlg.FileName; [System.Windows.MessageBox]::Show("Saved to:`n$($dlg.FileName)", 'Aetos') | Out-Null }
    catch { [System.Windows.MessageBox]::Show("Export failed: $($_.Exception.Message)", 'Aetos') | Out-Null }
})
$win.FindName('BtnImport').Add_Click({
    $dlg = New-Object System.Windows.Forms.OpenFileDialog
    $dlg.Filter = 'Aetos / larp settings (*.zip)|*.zip'
    if ($dlg.ShowDialog() -ne 'OK') { return }
    try {
        $zip = [IO.Compression.ZipFile]::OpenRead($dlg.FileName)
        try {
            $known = @($zip.Entries | Where-Object { $backupFiles -contains $_.FullName.Replace('/', '\') })
            if ($known.Count -eq 0) { throw 'No recognized settings files found in archive.' }
            Export-SettingsZip (Join-Path $Root ('settings-before-import-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.zip'))
            foreach ($e in $known) {
                $to = Join-Path $Root $e.FullName.Replace('/', '\')
                New-Item -ItemType Directory -Force (Split-Path $to) | Out-Null
                [IO.Compression.ZipFileExtensions]::ExtractToFile($e, $to, $true)
            }
        } finally { $zip.Dispose() }
        [System.Windows.MessageBox]::Show('Settings imported. Relaunching Aetos Launcher...', 'Aetos') | Out-Null
        Start-Process powershell -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-STA', '-File', ('"' + $PSCommandPath + '"') -WorkingDirectory $Root
        $win.Close()
    } catch { [System.Windows.MessageBox]::Show("Import failed: $($_.Exception.Message)", 'Aetos') | Out-Null }
})

# --- Footer & Sidebar Actions ---
$win.FindName('BtnLogs').Add_Click({
    $dir = Join-Path $Root 'logs'
    New-Item -ItemType Directory -Force $dir | Out-Null
    Start-Process explorer.exe $dir
})
$win.FindName('BtnZipLogs').Add_Click({
    $tmp = Join-Path $env:TEMP ('aetos-logs-' + [guid]::NewGuid().ToString('n'))
    New-Item -ItemType Directory -Force $tmp | Out-Null
    $files = @(Get-ChildItem (Join-Path $Root 'logs') -Filter *.log -ErrorAction SilentlyContinue)
    $files += @(Get-Item $ini, $modsIniFile -ErrorAction SilentlyContinue)
    $files += @(Get-ChildItem (Join-Path $Root 'data') -Recurse -Include settings.ini, crashes.log -ErrorAction SilentlyContinue)
    foreach ($f in $files) {
        $text = [IO.File]::ReadAllText($f.FullName)
        $text = $text.Replace("\Users\$env:USERNAME", '\Users\<user>').Replace("/Users/$env:USERNAME", '/Users/<user>')
        [IO.File]::WriteAllText((Join-Path $tmp $f.Name), $text)
    }
    $made = Join-Path $Root ('aetos-logs-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.zip')
    if ($files.Count -gt 0) {
        Compress-Archive -Path (Join-Path $tmp '*') -DestinationPath $made -Force
        Start-Process explorer.exe "/select,`"$made`""
    } else {
        [System.Windows.MessageBox]::Show('No logs found yet: start the game once.', 'Aetos') | Out-Null
    }
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
})
$win.FindName('BtnSave').Add_Click({
    Save-Choices
    [System.Windows.MessageBox]::Show('Settings and mod load order saved.', 'Aetos') | Out-Null
})
$win.FindName('BtnStart').Add_Click({
    Save-Choices
    $dir = if (Test-Path $gameDirFile) { (Get-Content $gameDirFile -TotalCount 1).Trim() } else { '' }
    if (-not $dir -or -not (Test-Path (Join-Path $dir 'game_scarlett_master.exe'))) {
        Select-Tab 0
        $win.FindName('BtnBrowse').RaiseEvent((New-Object System.Windows.RoutedEventArgs([System.Windows.Controls.Primitives.ButtonBase]::ClickEvent)))
        $dir = if (Test-Path $gameDirFile) { (Get-Content $gameDirFile -TotalCount 1).Trim() } else { '' }
        if (-not $dir -or -not (Test-Path (Join-Path $dir 'game_scarlett_master.exe'))) { return }
    }
    if (-not $NoStart) {
        $cmd = if ($consoles[$cConsole.SelectedIndex][1] -eq 's') { 'series-s.cmd' } else { 'series-x.cmd' }
        Start-Process -FilePath (Join-Path $Root $cmd) -WorkingDirectory $Root
    }
    $win.Close()
})

# Initialize Mods list, Sync state & starting tab
Render-ModsUi -1
if ($firstRun) { Set-Recommended } else { Sync-Picture 'start' }
if ($Tab -ge 0 -and $Tab -lt $pages.Count) { Select-Tab $Tab }
if ($SelfTest) {
    $win.Add_ContentRendered({ Write-Host "LAUNCHER_RENDERED_OK"; $win.Close() })
}

[void]$win.ShowDialog()
