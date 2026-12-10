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
    $sky = & $C 255 217 119 87     # #d97757, the app's accent (Theme.sky)
    $tiny = $S -le 24

    # Minimal: a flat charcoal tile (the app's page colour) and one flat accent glyph: a monitor outline.
    # No gradients, glow or border.
    $inset = [Math]::Max(0.5, 8*$u)
    $tw = $S - 2*$inset
    $bg = RR $inset $inset $tw $tw (56*$u)
    $g.FillPath((New-Object System.Drawing.SolidBrush (& $C 255 38 38 36)), $bg)  # #262624

    # Monitor outline on a 24-unit grid: screen 20x14 at (2,3), neck and foot below.
    # Small sizes get a bigger glyph and a thicker line so it stays readable.
    $area = if ($tiny) { 0.72 } elseif ($S -le 48) { 0.66 } else { 0.62 }
    $k = $S * $area / 24.0
    $ox = ($S - 24*$k) / 2; $oy = ($S - 24*$k) / 2 + 0.5*$k
    $lw = [Math]::Max(1.4, 1.8*$k)
    $pen = New-Object System.Drawing.Pen $sky, $lw
    $pen.StartCap = 'Round'; $pen.EndCap = 'Round'; $pen.LineJoin = 'Round'
    $g.DrawPath($pen, (RR ($ox + 2*$k) ($oy + 3*$k) (20*$k) (14*$k) (2.4*$k)))
    $g.DrawLine($pen, [single]($ox + 12*$k), [single]($oy + 17*$k), [single]($ox + 12*$k), [single]($oy + 21*$k))
    $g.DrawLine($pen, [single]($ox + 8*$k), [single]($oy + 21*$k), [single]($ox + 16*$k), [single]($oy + 21*$k))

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
