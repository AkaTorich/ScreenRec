# Builds ScreenRec with ASIO sound cards (cargo feature `asio`).
#   powershell -ExecutionPolicy Bypass -File tools\build.ps1          # installer (cargo tauri build)
#   powershell -ExecutionPolicy Bypass -File tools\build.ps1 dev      # debug exe (cargo build)
#
# ASIO needs, at build time:
#  - libclang (bindgen inside asio-sys): LIBCLANG_PATH, or LLVM installed, or `py -m pip install libclang`;
#  - the Steinberg ASIO SDK: asio-sys downloads it to %TEMP%\asio_sdk on the first build.
# SDK 2.3.5 includes its headers from the SDK root (host/..., common/...), which asio-sys 0.2.6 does not
# put on the include path, so it goes in here for the C++ compiler and for bindgen. bindgen's libclang may
# be older than the MSVC headers want, hence the STL version check is off for it.
param([string]$Mode = 'release')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

if (-not $env:LIBCLANG_PATH) {
    $found = @("$env:ProgramFiles\LLVM\bin") | Where-Object { Test-Path "$_\libclang.dll" } | Select-Object -First 1
    if (-not $found) {
        $found = & py -c "import clang,os;print(os.path.join(os.path.dirname(clang.__file__),'native'))" 2>$null
    }
    if (-not $found -or -not (Test-Path "$found\libclang.dll")) {
        throw 'libclang not found: install LLVM or run `py -m pip install libclang`'
    }
    $env:LIBCLANG_PATH = $found
}

$sdk = ($env:CPAL_ASIO_DIR, (Join-Path $env:TEMP 'asio_sdk') | Where-Object { $_ } | Select-Object -First 1) -replace '\\', '/'
$env:CXXFLAGS = "-I$sdk"
$env:BINDGEN_EXTRA_CLANG_ARGS = "-I$sdk -D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"
# Windows sometimes locks cargo's temporary files inside the project folder
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $env:USERPROFILE 'cargo-target\screenrec' }

Push-Location $root
try {
    if ($Mode -eq 'dev') { cargo build --features asio } else { cargo tauri build --features asio }
    if ($LASTEXITCODE) { throw "build failed ($LASTEXITCODE)" }
} finally { Pop-Location }
