# Regenerates assets/icon.png and assets/icon.ico (run: powershell -File assets\make-icon.ps1)
Add-Type -AssemblyName System.Drawing
$here = $PSScriptRoot

function New-IconBitmap([int]$S) {
    $bmp = New-Object System.Drawing.Bitmap $S, $S
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'HighQuality'; $g.Clear([System.Drawing.Color]::Transparent)
    $u = $S / 256.0
    function RR($x,$y,$w,$h,$rad0) {
        $p = New-Object System.Drawing.Drawing2D.GraphicsPath
        $d = $rad0*2
        $p.AddArc($x,$y,$d,$d,180,90); $p.AddArc($x+$w-$d,$y,$d,$d,270,90)
        $p.AddArc($x+$w-$d,$y+$h-$d,$d,$d,0,90); $p.AddArc($x,$y+$h-$d,$d,$d,90,90); $p.CloseFigure(); $p
    }
    $C = { param($a,$r,$gg,$b) [System.Drawing.Color]::FromArgb($a,$r,$gg,$b) }
    $sky = & $C 255 56 189 248     # #38bdf8, the app's accent
    $skyHi = & $C 255 125 211 252  # #7dd3fc, lighter top of the glyph
    $tiny = $S -le 24

    # Tile: navy, a little lighter at the top, with a thin sky border and a soft top sheen.
    $inset = [Math]::Max(0.5, 8*$u)
    $tw = $S - 2*$inset
    $bg = RR $inset $inset $tw $tw (56*$u)
    $tb = New-Object System.Drawing.Drawing2D.LinearGradientBrush ([System.Drawing.PointF]::new(0,$inset)), ([System.Drawing.PointF]::new(0,$S-$inset)), (& $C 255 18 48 72), (& $C 255 9 20 36)
    $g.FillPath($tb, $bg)
    if (-not $tiny) {
        $g.SetClip($bg)
        $glow = New-Object System.Drawing.Drawing2D.GraphicsPath
        $glow.AddEllipse([single]($S*0.10), [single](-$S*0.55), [single]($S*0.80), [single]($S*0.95))
        $pg = New-Object System.Drawing.Drawing2D.PathGradientBrush $glow
        $pg.CenterColor = & $C 60 56 189 248
        $pg.SurroundColors = @(& $C 0 56 189 248)
        $g.FillPath($pg, $glow)
        $g.ResetClip()
    }
    $edge = New-Object System.Drawing.Pen (& $C 120 56 189 248), ([Math]::Max(1.0, 4*$u))
    $g.DrawPath($edge, $bg)

    # Monitor on a 24-unit grid: screen 20x14 at (2,3), neck and foot below.
    # Small sizes get a bigger glyph and a thicker line so it stays readable.
    $area = if ($tiny) { 0.66 } elseif ($S -le 48) { 0.58 } else { 0.54 }
    $k = $S * $area / 24.0
    $ox = ($S - 24*$k) / 2; $oy = ($S - 24*$k) / 2 + 0.5*$k
    $lw = [Math]::Max(1.4, 2.0*$k)
    $screen = RR ($ox + 2*$k) ($oy + 3*$k) (20*$k) (14*$k) (2.2*$k)
    # Faint tinted screen.
    $g.FillPath((New-Object System.Drawing.SolidBrush (& $C 40 56 189 248)), $screen)
    $gb = New-Object System.Drawing.Drawing2D.LinearGradientBrush ([System.Drawing.PointF]::new(0,$oy + 2*$k)), ([System.Drawing.PointF]::new(0,$oy + 22*$k)), $skyHi, $sky
    $pen = New-Object System.Drawing.Pen $gb, $lw
    $pen.StartCap = 'Round'; $pen.EndCap = 'Round'; $pen.LineJoin = 'Round'
    $g.DrawPath($pen, $screen)
    $g.DrawLine($pen, [single]($ox + 12*$k), [single]($oy + 17*$k), [single]($ox + 12*$k), [single]($oy + 21*$k))
    $g.DrawLine($pen, [single]($ox + 8*$k), [single]($oy + 21*$k), [single]($ox + 16*$k), [single]($oy + 21*$k))

    # AI sparkle in the middle of the screen (skipped where it would be a smudge).
    if ($S -ge 48) {
        $cx = $ox + 12*$k; $cy = $oy + 10*$k; $Ro = 4.6*$k; $Ri = 1.1*$k
        $pts = New-Object System.Collections.ArrayList
        for ($i = 0; $i -lt 8; $i++) {
            $rad = if ($i % 2 -eq 0) { $Ro } else { $Ri }
            $a = -[Math]::PI/2 + $i*[Math]::PI/4
            [void]$pts.Add([System.Drawing.PointF]::new($cx + $rad*[Math]::Cos($a), $cy + $rad*[Math]::Sin($a)))
        }
        $g.FillPolygon((New-Object System.Drawing.SolidBrush $skyHi), [System.Drawing.PointF[]]$pts.ToArray())
    }
    $g.Dispose(); $bmp
}

function PngBytes($bmp) { $ms = New-Object System.IO.MemoryStream; $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png); $ms.ToArray() }

$big = New-IconBitmap 256
$big.Save((Join-Path $here 'icon.png'), [System.Drawing.Imaging.ImageFormat]::Png)

$sizes = 16,24,32,48,64,128,256
$imgs = New-Object System.Collections.ArrayList; foreach ($s in $sizes) { [void]$imgs.Add([byte[]](PngBytes (New-IconBitmap $s))) }
$ms = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter $ms
$bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$sizes.Count)
$off = 6 + 16*$sizes.Count
for ($i=0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]; $b = $imgs[$i]
    $bw.Write([byte]($(if ($s -ge 256) {0} else {$s}))); $bw.Write([byte]($(if ($s -ge 256) {0} else {$s})))
    $bw.Write([byte]0); $bw.Write([byte]0); $bw.Write([uint16]1); $bw.Write([uint16]32)
    $bw.Write([uint32]$b.Length); $bw.Write([uint32]$off); $off += $b.Length
}
foreach ($b in $imgs) { $bw.Write($b) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $here 'icon.ico'), $ms.ToArray())
