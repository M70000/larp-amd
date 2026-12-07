<#
.SYNOPSIS
    A/B benchmark comparison for larp-amd play.log files.
.DESCRIPTION
    Parses 5-second host frame timing lines, present pacing lines, XeSS FG lines,
    and optional LARP_PROFILE_BREAKDOWN=1 subsystem breakdown lines from two
    play.log files and outputs a Markdown comparison table ready for GitHub PRs.
.EXAMPLE
    .\tools\compare-logs.ps1 -Baseline baseline.log -Candidate candidate.log
#>
param(
    [Parameter(Mandatory = $true)][string]$Baseline,
    [Parameter(Mandatory = $true)][string]$Candidate,
    [int]$MinDraws = 1000
)

$ErrorActionPreference = 'Stop'
$ci = [Globalization.CultureInfo]::InvariantCulture

function Parse-PlayLog([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { throw "Log not found: $Path" }
    $lines = Get-Content -LiteralPath $Path
    $reHost = [regex]'([0-9.]+) fps, ([0-9.]+) ms/frame \(([0-9.]+) ms preparing: copies ([0-9.]+) ms ([0-9.]+) MB; ([0-9.]+) ms on the GPU; ([0-9.]+) ms copying back ([0-9.]+) MB\), (\d+) draws/frame'
    $rePacing = [regex]'times between presents over \d+ frames: shortest ([0-9.]+) ms, median ([0-9.]+), 95th percentile ([0-9.]+), 99th ([0-9.]+), longest ([0-9.]+)'
    $reXefg = [regex]'XeSS frame generation: ([0-9.]+) presents a second, ([0-9.]+) pictures shown; between presents longest ([0-9.]+) ms, (\d+) over 50 ms, (\d+) over 100 ms'

    $frames = New-Object System.Collections.Generic.List[object]
    $pacings = New-Object System.Collections.Generic.List[object]
    $xefgs = New-Object System.Collections.Generic.List[object]

    foreach ($l in $lines) {
        $m = $reHost.Match($l)
        if ($m.Success -and [int]$m.Groups[9].Value -ge $MinDraws) {
            $fps = [double]::Parse($m.Groups[1].Value, $ci)
            $ms = [double]::Parse($m.Groups[2].Value, $ci)
            $prep = [double]::Parse($m.Groups[3].Value, $ci)
            $gpu = [double]::Parse($m.Groups[6].Value, $ci)
            $draws = [int]$m.Groups[9].Value
            $frames.Add([PSCustomObject]@{
                Fps = $fps; Ms = $ms; Prep = $prep; Gpu = $gpu
                Other = [Math]::Max(0.0, $ms - $prep - $gpu); Draws = $draws
            })
            continue
        }
        $mp = $rePacing.Match($l)
        if ($mp.Success) {
            $pacings.Add([PSCustomObject]@{
                P95 = [double]::Parse($mp.Groups[3].Value, $ci)
                P99 = [double]::Parse($mp.Groups[4].Value, $ci)
                Longest = [double]::Parse($mp.Groups[5].Value, $ci)
            })
            continue
        }
        $mx = $reXefg.Match($l)
        if ($mx.Success) {
            $raw = [double]::Parse($mx.Groups[1].Value, $ci)
            $shown = [double]::Parse($mx.Groups[2].Value, $ci)
            if ($shown -gt ($raw * 1.5)) {
                $xefgs.Add([PSCustomObject]@{
                    Raw = $raw; Shown = $shown
                    Over50 = [int]$mx.Groups[4].Value; Over100 = [int]$mx.Groups[5].Value
                })
            }
        }
    }

    if ($frames.Count -eq 0) { throw "No gameplay windows (draws >= $MinDraws) found in $Path" }
    $sortedFps = ($frames | Sort-Object Fps)
    $n = $frames.Count
    [PSCustomObject]@{
        Windows = $n
        AvgFps = ($frames | Measure-Object Fps -Average).Average
        MedFps = $sortedFps[[int]($n / 2)].Fps
        P10Fps = $sortedFps[[int]($n * 0.1)].Fps
        AvgMs = ($frames | Measure-Object Ms -Average).Average
        AvgPrep = ($frames | Measure-Object Prep -Average).Average
        AvgGpu = ($frames | Measure-Object Gpu -Average).Average
        AvgOther = ($frames | Measure-Object Other -Average).Average
        AvgDraws = ($frames | Measure-Object Draws -Average).Average
        AvgP99 = if ($pacings.Count -gt 0) { ($pacings | Measure-Object P99 -Average).Average } else { 0.0 }
        MaxLongest = if ($pacings.Count -gt 0) { ($pacings | Measure-Object Longest -Maximum).Maximum } else { 0.0 }
        XeShown = if ($xefgs.Count -gt 0) { ($xefgs | Measure-Object Shown -Average).Average } else { 0.0 }
        Over100 = if ($xefgs.Count -gt 0) { ($xefgs | Measure-Object Over100 -Sum).Sum } else { 0 }
    }
}

$a = Parse-PlayLog $Baseline
$b = Parse-PlayLog $Candidate

function FmtDelta([double]$old, [double]$new, [string]$unit, [bool]$higherBetter = $true) {
    $d = $new - $old
    $pct = if ($old -ne 0) { 100.0 * $d / $old } else { 0.0 }
    $sign = if ($d -ge 0) { "+" } else { "" }
    return ("{0}{1:N2} {2} ({0}{3:N1}%)" -f $sign, $d, $unit, $pct)
}

Write-Output "## Experimental A/B Results (Raw FPS separated from Frame Generation)"
Write-Output ""
Write-Output "| Metric | Baseline (n=$($a.Windows)) | Candidate (n=$($b.Windows)) | Delta |"
Write-Output "|---|---:|---:|---:|"
Write-Output ("| **Raw FPS (avg)** | {0:N2} fps | {1:N2} fps | {2} |" -f $a.AvgFps, $b.AvgFps, (FmtDelta $a.AvgFps $b.AvgFps "fps" $true))
Write-Output ("| **Raw FPS (median)** | {0:N2} fps | {1:N2} fps | {2} |" -f $a.MedFps, $b.MedFps, (FmtDelta $a.MedFps $b.MedFps "fps" $true))
Write-Output ("| **Raw FPS (p10 / low)** | {0:N2} fps | {1:N2} fps | {2} |" -f $a.P10Fps, $b.P10Fps, (FmtDelta $a.P10Fps $b.P10Fps "fps" $true))
Write-Output ("| Frame time (avg) | {0:N2} ms | {1:N2} ms | {2} |" -f $a.AvgMs, $b.AvgMs, (FmtDelta $a.AvgMs $b.AvgMs "ms" $false))
Write-Output ("| `larp` Prep (CPU) | {0:N2} ms | {1:N2} ms | {2} |" -f $a.AvgPrep, $b.AvgPrep, (FmtDelta $a.AvgPrep $b.AvgPrep "ms" $false))
Write-Output ("| GPU wait | {0:N2} ms | {1:N2} ms | {2} |" -f $a.AvgGpu, $b.AvgGpu, (FmtDelta $a.AvgGpu $b.AvgGpu "ms" $false))
Write-Output ("| Title / Recording CPU | {0:N2} ms | {1:N2} ms | {2} |" -f $a.AvgOther, $b.AvgOther, (FmtDelta $a.AvgOther $b.AvgOther "ms" $false))
Write-Output ("| Present p99 (avg) | {0:N2} ms | {1:N2} ms | {2} |" -f $a.AvgP99, $b.AvgP99, (FmtDelta $a.AvgP99 $b.AvgP99 "ms" $false))
Write-Output ("| Longest hitch | {0:N1} ms | {1:N1} ms | {2} |" -f $a.MaxLongest, $b.MaxLongest, (FmtDelta $a.MaxLongest $b.MaxLongest "ms" $false))
if ($a.XeShown -gt 0 -or $b.XeShown -gt 0) {
    Write-Output ("| **Displayed FPS (XeSS 2x)** | {0:N2} fps | {1:N2} fps | {2} |" -f $a.XeShown, $b.XeShown, (FmtDelta $a.XeShown $b.XeShown "fps" $true))
    Write-Output ("| Stutters > 100 ms | {0} | {1} | {2} |" -f $a.Over100, $b.Over100, ($b.Over100 - $a.Over100))
}
Write-Output ("| Avg draws/frame | {0:N0} | {1:N0} | — |" -f $a.AvgDraws, $b.AvgDraws)
