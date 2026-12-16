param(
    [ValidateSet("run", "test", "train", "build", "release")]
    [string]$Action = "run"
)

$lld = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnullvm\lib\rustlib\x86_64-pc-windows-gnullvm\bin\rust-lld.exe"
$wk = "C:\Program Files (x86)\Windows Kits\10\Lib\10.0.19041.0\um\x64"
$sep = [char]0x1f

if ((Test-Path $lld) -and (Test-Path $wk)) {
    $env:CARGO_ENCODED_RUSTFLAGS = "-C${sep}linker=$lld${sep}-C${sep}linker-flavor=ld.lld${sep}-L${sep}native=$wk"
    $toolchain = "stable-x86_64-pc-windows-gnullvm"
} else {
    $toolchain = "stable"
}

switch ($Action) {
    "test" { rustup run $toolchain cargo test --workspace }
    "train" { rustup run $toolchain cargo run -p rsukt-server -- --train --distill }
    "build" { rustup run $toolchain cargo build --workspace }
    "release" { rustup run $toolchain cargo build --release }
    "run" { rustup run $toolchain cargo run -p rsukt-server }
}
