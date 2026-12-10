# Build Tauri on this checkout's Windows GNU toolchain.
# Point SUGAR_GNU_RESOURCE_TOOLS at a directory containing windres.exe.
$workspace = Split-Path -Parent $PSScriptRoot
$offlineTools = Join-Path $workspace 'artifacts\m5-b\gnu-res\Library\mingw-w64\bin'
if ($env:SUGAR_GNU_RESOURCE_TOOLS) {
    $offlineTools = $env:SUGAR_GNU_RESOURCE_TOOLS
}
if (!(Test-Path -LiteralPath (Join-Path $offlineTools 'windres.exe') -PathType Leaf) -and
    !(Get-Command windres.exe -ErrorAction SilentlyContinue)) {
    throw 'Tauri requires windres.exe. Set SUGAR_GNU_RESOURCE_TOOLS as documented in README.md.'
}

$oldPath = $env:Path
try {
    if (Test-Path -LiteralPath (Join-Path $offlineTools 'windres.exe') -PathType Leaf) {
        $env:Path = "$offlineTools;$oldPath"
    }
    if (!(Get-Command gcc.exe -ErrorAction SilentlyContinue)) {
        $shimDirectory = Join-Path $workspace 'artifacts\m5-b\gnu-res\preprocessor'
        New-Item -ItemType Directory -Force -Path $shimDirectory | Out-Null
        $shim = Join-Path $shimDirectory 'gcc.exe'
        $sourcePath = Join-Path $shimDirectory 'TauriRc.cs'
        $compiler = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        $source = @"
using System;
using System.IO;
using System.Text.RegularExpressions;

internal static class TauriRc
{
    private static int Main(string[] args)
    {
        if (Array.IndexOf(args, "-E") < 0) return 1;
        string input = Array.Find(args, path =>
            !path.StartsWith("-") && Path.GetFileName(path) == "resource.rc" && File.Exists(path));
        if (input == null) return 1;
        byte[] source = File.ReadAllBytes(input);
        // Tauri's generated file uses literal resource declarations and a codepage pragma.
        // Delegate all files using actual C preprocessing to a full GCC toolchain.
        string content = System.Text.Encoding.UTF8.GetString(source);
        if (Regex.IsMatch(content, @"(?m)^\s*#(?!\s*pragma\s+code_page\()")) return 1;
        // Older windres does not accept a UTF-8 path inside an ICON declaration.
        // Cargo invokes it from the package folder, where the icon has an ASCII relative name.
        if (File.Exists("icons/icon.ico"))
            content = Regex.Replace(content, "(?m)^32512 ICON \"[^\r\n]+\r?$", "32512 ICON \"icons/icon.ico\"");
        source = new System.Text.UTF8Encoding(false).GetBytes(content);
        Console.OpenStandardOutput().Write(source, 0, source.Length);
        return 0;
    }
}
"@
        if (!(Test-Path -LiteralPath $shim -PathType Leaf) -or
            !(Test-Path -LiteralPath $sourcePath -PathType Leaf) -or
            (Get-Content -LiteralPath $sourcePath -Raw).TrimEnd() -cne $source.TrimEnd()) {
            Set-Content -LiteralPath $sourcePath -Value $source -Encoding UTF8
            & $compiler /nologo "/out:$shim" $sourcePath
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
        $env:Path = "$shimDirectory;$env:Path"
    }
    $base = Join-Path $PSScriptRoot 'windows-gnu-cargo.ps1'
    & $base @args
    exit $LASTEXITCODE
}
finally {
    $env:Path = $oldPath
}
