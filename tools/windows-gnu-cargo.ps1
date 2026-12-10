# Run Cargo with the bundled GNU linker in a Unicode workspace.
# This shim replaces missing GNU assembler support using Rust's own COFF librarian.
# Quote the Cargo argument separator so PowerShell passes it through the script.
# Example: & ./tools/windows-gnu-cargo.ps1 clippy --offline '--' -D warnings
$workspace = Split-Path -Parent $PSScriptRoot
$shimDir = Join-Path $workspace 'artifacts\m5-a\local-tooling'
$shimSource = Join-Path $shimDir 'ImportTool.cs'
$shim = Join-Path $shimDir 'dlltool.exe'
$compiler = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$source = @"
using System;
using System.Diagnostics;
using System.IO;
using System.Text;

internal static class ImportTool
{
    private static string Argument(string[] args, string flag)
    {
        int index = Array.IndexOf(args, flag);
        if (index < 0 || index + 1 == args.Length)
            throw new ArgumentException("Missing dlltool argument " + flag);
        return args[index + 1];
    }

    private static int Main(string[] args)
    {
        try
        {
            if (Argument(args, "-m") != "i386:x86-64")
                throw new NotSupportedException("The Sugar GNU toolchain targets x86_64.");
            string input = Argument(args, "-d");
            string module = Argument(args, "-D");
            string output = Argument(args, "-l");
            string linker = Environment.GetEnvironmentVariable("SUGAR_LOCAL_RUST_LLD");
            string definition = output + ".lld.def";
            try
            {
                // Rust gives GNU dlltool the DLL name separately; LLVM lib reads it from the def.
                File.WriteAllText(definition, "LIBRARY " + module + "\n" + File.ReadAllText(input),
                                  new UTF8Encoding(false));
                var start = new ProcessStartInfo(linker,
                    "-flavor link /lib /machine:x64 /def:\"" + definition + "\" /out:\"" + output + "\"")
                    { UseShellExecute = false, CreateNoWindow = true };
                using (var process = Process.Start(start))
                {
                    process.WaitForExit();
                    return process.ExitCode;
                }
            }
            finally
            {
                File.Delete(definition);
            }
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error.Message);
            return 1;
        }
    }
}
"@

Push-Location -LiteralPath $workspace
$oldPath = $env:Path
$oldLinker = $env:SUGAR_LOCAL_RUST_LLD
try {
    $sysroot = & rustc --print sysroot
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $bundledLinker = Join-Path $sysroot 'lib\rustlib\x86_64-pc-windows-gnu\bin\rust-lld.exe'
    if (!(Test-Path -LiteralPath $bundledLinker -PathType Leaf)) {
        throw 'The Sugar x86_64 Windows GNU toolchain and its bundled Rust LLD are required.'
    }

    New-Item -ItemType Directory -Force -Path $shimDir | Out-Null
    $matchesSource = (Test-Path -LiteralPath $shimSource -PathType Leaf) -and
                     ((Get-Content -LiteralPath $shimSource -Raw).TrimEnd() -ceq $source.TrimEnd())
    if (!$matchesSource -or !(Test-Path -LiteralPath $shim -PathType Leaf)) {
        if (!(Test-Path -LiteralPath $compiler -PathType Leaf)) {
            throw 'The Windows .NET Framework C# compiler is required to prepare the local dlltool shim.'
        }
        Set-Content -LiteralPath $shimSource -Encoding UTF8 -Value $source
        & $compiler /nologo "/out:$shim" $shimSource
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    $env:Path = "$shimDir;$oldPath"
    $env:SUGAR_LOCAL_RUST_LLD = $bundledLinker
    & cargo @args
    exit $LASTEXITCODE
}
finally {
    $env:Path = $oldPath
    $env:SUGAR_LOCAL_RUST_LLD = $oldLinker
    Pop-Location
}
