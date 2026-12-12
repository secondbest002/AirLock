$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$repoRoot = (Get-Location).Path
$iconsDir = Join-Path $repoRoot "src-tauri\icons"
if (!(Test-Path $iconsDir)) { New-Item -ItemType Directory -Force -Path $iconsDir | Out-Null }

$monogramA = @(
    @(218, 108), @(294, 108), @(418, 398), @(342, 398),
    @(276, 332), @(276, 228), @(256, 180), @(236, 228),
    @(236, 332), @(170, 398), @(94, 398)
)

function New-RoundedRectPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Render-AirlockIcon([string]$variant, [int]$size, [bool]$fullBleed) {
    $ss = 4
    $S = $size * $ss
    $k = [float]$S / 512.0

    $hi = New-Object System.Drawing.Bitmap($S, $S, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($hi)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $bgBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 22, 24, 29))
    $rimPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 62, 68, 82), [Math]::Max(1.0, 10.0 * $k))
    $whiteBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)

    if ($fullBleed) {
        $g.FillRectangle($bgBrush, 0, 0, $S, $S)
        $bw = [float][Math]::Max(1.0, 10.0 * $k)
        $g.DrawRectangle($rimPen, $bw / 2.0, $bw / 2.0, $S - $bw, $S - $bw)
    } else {
        $pad = 14.0 * $k
        $rad = 108.0 * $k
        $path = New-RoundedRectPath $pad $pad ($S - 2.0 * $pad) ($S - 2.0 * $pad) $rad
        $g.FillPath($bgBrush, $path)
        $g.DrawPath($rimPen, $path)
        $path.Dispose()
    }

    if ($variant -eq "airlock") {
        $pts = New-Object System.Drawing.PointF[] $monogramA.Count
        for ($i = 0; $i -lt $monogramA.Count; $i++) {
            $pts[$i] = New-Object System.Drawing.PointF(([float]$monogramA[$i][0] * $k), ([float]$monogramA[$i][1] * $k))
        }
        $g.FillPolygon($whiteBrush, $pts)
    } else {
        $pts = New-Object System.Drawing.PointF[] $monogramA.Count
        for ($i = 0; $i -lt $monogramA.Count; $i++) {
            $sx = (($monogramA[$i][0] - 256.0) * 0.76 + 256.0 - 34.0) * $k
            $sy = (($monogramA[$i][1] - 256.0) * 0.76 + 256.0 - 34.0) * $k
            $pts[$i] = New-Object System.Drawing.PointF([float]$sx, [float]$sy)
        }
        $g.FillPolygon($whiteBrush, $pts)

        $badgeColor = [System.Drawing.Color]::FromArgb(255, 178, 187, 200)
        if ($variant -eq "code") {
            $pen = New-Object System.Drawing.Pen($badgeColor, [float][Math]::Max(2.0, 16.0 * $k))
            $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
            $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
            $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

            $g.DrawLines($pen, [System.Drawing.PointF[]]@(
                (New-Object System.Drawing.PointF((334.0 * $k), (356.0 * $k))),
                (New-Object System.Drawing.PointF((306.0 * $k), (388.0 * $k))),
                (New-Object System.Drawing.PointF((334.0 * $k), (420.0 * $k)))
            ))
            $g.DrawLine($pen, (376.0 * $k), (344.0 * $k), (348.0 * $k), (432.0 * $k))
            $g.DrawLines($pen, [System.Drawing.PointF[]]@(
                (New-Object System.Drawing.PointF((390.0 * $k), (356.0 * $k))),
                (New-Object System.Drawing.PointF((418.0 * $k), (388.0 * $k))),
                (New-Object System.Drawing.PointF((390.0 * $k), (420.0 * $k)))
            ))
            $pen.Dispose()
        } elseif ($variant -eq "notebook") {
            $pen = New-Object System.Drawing.Pen($badgeColor, [float][Math]::Max(2.0, 13.0 * $k))
            $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
            $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
            $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

            $g.DrawLines($pen, [System.Drawing.PointF[]]@(
                (New-Object System.Drawing.PointF((366.0 * $k), (360.0 * $k))),
                (New-Object System.Drawing.PointF((352.0 * $k), (350.0 * $k))),
                (New-Object System.Drawing.PointF((312.0 * $k), (350.0 * $k))),
                (New-Object System.Drawing.PointF((312.0 * $k), (418.0 * $k))),
                (New-Object System.Drawing.PointF((352.0 * $k), (418.0 * $k))),
                (New-Object System.Drawing.PointF((366.0 * $k), (428.0 * $k)))
            ))
            $g.DrawLines($pen, [System.Drawing.PointF[]]@(
                (New-Object System.Drawing.PointF((366.0 * $k), (360.0 * $k))),
                (New-Object System.Drawing.PointF((380.0 * $k), (350.0 * $k))),
                (New-Object System.Drawing.PointF((420.0 * $k), (350.0 * $k))),
                (New-Object System.Drawing.PointF((420.0 * $k), (418.0 * $k))),
                (New-Object System.Drawing.PointF((380.0 * $k), (418.0 * $k))),
                (New-Object System.Drawing.PointF((366.0 * $k), (428.0 * $k)))
            ))
            $g.DrawLine($pen, (366.0 * $k), (360.0 * $k), (366.0 * $k), (428.0 * $k))
            $pen.Dispose()
        }
    }

    $bgBrush.Dispose(); $rimPen.Dispose(); $whiteBrush.Dispose(); $g.Dispose()

    $out = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $og = [System.Drawing.Graphics]::FromImage($out)
    $og.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $og.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $og.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $og.DrawImage($hi, 0, 0, $size, $size)
    $og.Dispose(); $hi.Dispose()
    return $out
}

function Get-PngBytes([string]$variant, [int]$size, [bool]$fullBleed) {
    $bmp = Render-AirlockIcon $variant $size $fullBleed
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $bytes = $ms.ToArray()
    $ms.Dispose()
    return ,$bytes
}

@(
    @(32, "32x32.png"),
    @(64, "64x64.png"),
    @(128, "128x128.png"),
    @(256, "128x128@2x.png"),
    @(512, "icon.png")
) | ForEach-Object {
    $bytes = Get-PngBytes "airlock" $_[0] $false
    [System.IO.File]::WriteAllBytes((Join-Path $iconsDir $_[1]), $bytes)
}

$icoSizes = @(16, 24, 32, 48, 64, 128, 256)
$icoPngs = @()
foreach ($sz in $icoSizes) { $icoPngs += ,(Get-PngBytes "airlock" $sz $false) }
$msIco = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($msIco)
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]$icoSizes.Count)
$offset = 6 + (16 * $icoSizes.Count)
for ($i = 0; $i -lt $icoSizes.Count; $i++) {
    $sz = $icoSizes[$i]
    $png = $icoPngs[$i]
    $dim = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
    $bw.Write($dim)
    $bw.Write($dim)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$png.Length)
    $bw.Write([uint32]$offset)
    $offset += $png.Length
}
foreach ($png in $icoPngs) { $bw.Write($png) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $iconsDir "icon.ico"), $msIco.ToArray())
$bw.Dispose(); $msIco.Dispose()

function Write-BE32([System.IO.MemoryStream]$stream, [int]$val) {
    $b = [System.BitConverter]::GetBytes([int]$val)
    [Array]::Reverse($b)
    $stream.Write($b, 0, 4)
}
$msBody = New-Object System.IO.MemoryStream
foreach ($entry in @(@("ic07", 128), @("ic08", 256), @("ic09", 512))) {
    $png = Get-PngBytes "airlock" $entry[1] $false
    $tag = [System.Text.Encoding]::ASCII.GetBytes($entry[0])
    $msBody.Write($tag, 0, 4)
    Write-BE32 $msBody ($png.Length + 8)
    $msBody.Write($png, 0, $png.Length)
}
$bodyBytes = $msBody.ToArray()
$msBody.Dispose()
$msIcns = New-Object System.IO.MemoryStream
$hdr = [System.Text.Encoding]::ASCII.GetBytes("icns")
$msIcns.Write($hdr, 0, 4)
Write-BE32 $msIcns ($bodyBytes.Length + 8)
$msIcns.Write($bodyBytes, 0, $bodyBytes.Length)
[System.IO.File]::WriteAllBytes((Join-Path $iconsDir "icon.icns"), $msIcns.ToArray())
$msIcns.Dispose()

@(
    @("airlock", "mcp-airlock.png"),
    @("code", "mcp-codeair.png"),
    @("notebook", "mcp-notebookair.png")
) | ForEach-Object {
    $bytes = Get-PngBytes $_[0] 256 $true
    [System.IO.File]::WriteAllBytes((Join-Path $iconsDir $_[1]), $bytes)
}

Write-Output "AIRLOCK_ICONS_GENERATED_OK"
