#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

kernel=$1
only=${2:-}
accel=${ACCEL:-}
if [[ -z $accel ]]; then
    accel=tcg
    [[ -w /dev/kvm ]] && accel=kvm
fi
mkdir -p build
cpu=max
[[ $accel == kvm ]] && cpu=max,migratable=no
results=$(mktemp -d build/results.XXXXXX)
trap 'rm -rf "$results"' EXIT
count=0

# 33 = pass, 35 = fail, 124 = timeout
expect() {
    local name=$1 mode=$2 cpus=$3 ram=$4 seconds=$5 expected=$6 text=$7
    [[ -n $only && $name != *"$only"* ]] && return
    count=$((count + 1))
    while (($(jobs -rp | wc -l) >= 3)); do wait -n || true; done
    run "$count" "$@" &
}

run() {
    local id=$1 name=$2 mode=$3 cpus=$4 ram=$5 seconds=$6 expected=$7 text=$8
    local base=build/test-$accel${BIOS:+-uefi}-${mode%% *}-$cpus-$ram status=0
    scripts/iso.sh "$kernel" "$base.iso" "test=$mode ram=$ram"
    local firmware=()
    [[ -n ${BIOS:-} ]] && firmware=(-bios "$BIOS")
    timeout --kill-after=5 "$seconds" qemu-system-x86_64 \
        -machine q35,memory-backend=ram -accel "$accel" -cpu "$cpu" -m "${ram}M" \
        -object "memory-backend-memfd,id=ram,size=${ram}M" -smp "$cpus" "${firmware[@]}" -cdrom "$base.iso" \
        -display none -serial "file:$base.log" -monitor none -no-reboot \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 2> /dev/null || status=$?
    rm -f "$base.iso"
    if [[ $status -eq $expected ]] && grep -qF -- "$text" "$base.log"; then
        echo "ok    $name" > "$results/$(printf %03d "$id")"
    else
        {
            echo "FAIL  $name (status $status, expected $expected with \"$text\")"
            sed 's/^/      | /' "$base.log"
        } > "$results/$(printf %03d "$id")"
    fi
}

echo "testing with $accel${BIOS:+ and UEFI}"
expect "all tests pass on 1 CPU" pass 1 256 120 33 "TEST PASS"
expect "all tests pass on 4 CPUs" pass 4 256 120 33 "TEST PASS"
expect "the v1 goals on 4 CPUs" goals 4 256 120 33 "TEST PASS"
expect "RAM above 4 GiB works" pass 1 3072 120 33 "RAM above 4 GiB works"
expect "a panic is reported" panic 1 256 60 35 "PANIC at kernel/src/selftest.rs:"
expect "a page fault prints its address and cause" page-fault 1 256 60 35 \
    "page fault at 0xffffd00000000000: kernel write, not mapped"
expect "a double fault prints a message" double-fault 1 256 60 35 "double fault, error 0x0"
expect "kernel code is read-only" write-code 1 256 60 35 "kernel write, access denied"
expect "kernel code is read-only in the direct map" write-code-alias 1 256 60 35 \
    "page fault at 0xffff8000"
expect "a double free panics" double-free 1 256 60 35 "bad free of frame"
expect "the kernel cannot read user memory" smap 1 256 60 35 "kernel read, access denied"
expect "the kernel cannot run user memory" smep 1 256 60 35 "kernel execute, access denied"
expect "a stack overflow gives a clear panic" stack-overflow 1 256 60 35 "kernel stack overflow"
if [[ -n ${LONG:-} ]]; then
    expect "the clock follows the host for 60 seconds" clock 1 256 120 33 "TEST PASS"
    expect "1 million sleep and wake pairs" wake 4 256 600 33 "TEST PASS"
    expect "10,000 create and kill cycles" cycles 4 256 600 33 "TEST PASS"
    expect "1 million messages and signals" messages 4 256 600 33 "TEST PASS"
    expect "random system calls" "random seconds=60" 4 256 200 33 "TEST PASS"
    expect "map and unmap stress" "stress seconds=5" 4 256 200 33 "TEST PASS"
fi
expect "taking locks in the wrong order panics" lock-order 1 256 60 35 "wrong lock order"
expect "a hang times out" hang 1 256 15 124 "Hello from KelvOS"
wait

cat "$results"/*
! grep -q "^FAIL" "$results"/*
