<#
.SYNOPSIS
  Checks in a release exe what recovering from a lost graphics device depends on (#131, #139).

.DESCRIPTION
  - No test code: the Cargo feature graphics-loss-test is for test builds only.
  - The source path of egui-wgpu's renderer, with the crate folder in it. The app recognises the
    panic over a lost device by that folder (core::graphics::is_graphics_source), and the release
    build rewrites these paths. The whole path, because the app itself holds "egui-wgpu-".
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Exe)

$ErrorActionPreference = 'Stop'
$text = [IO.File]::ReadAllText((Resolve-Path $Exe).Path, [Text.Encoding]::Latin1)
if ($text.Contains('THL_TEST_GRAPHICS_LOSS')) { throw 'the release exe contains test code' }
$path = [regex]::Match($text, '[\\/]egui-wgpu-\d[\w.+-]*[\\/]src[\\/]renderer\.rs')
if (-not $path.Success) { throw 'the exe does not hold the source path of egui-wgpu, so the app would not recognise the panic over a lost graphics device' }
Write-Output "No test code; the source path of egui-wgpu is there: $($path.Value)"
