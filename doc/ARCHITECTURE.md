# KelvOS Kernel Architecture

KelvOS is a general-purpose, capability-based microkernel for x86-64. The kernel provides isolation, execution, communication and access control. Everything else runs in user space.

Some parts described here are planned. [Current state](#current-state) shows what works today.

## Overview

```text
+---------------------------------------------------------------+
|                         Applications                          |
+---------------------------------------------------------------+
|                        System services                        |
|     process manager | filesystem | network | device manager   |
+---------------------------------------------------------------+
|                          User drivers                         |
|            storage | network | input | graphics               |
+===============================================================+
|                     System call interface                     |
+---------------------------------------------------------------+
|                         KelvOS kernel                         |
|                                                               |
|     Capability manager     |     Interprocess communication   |
|     Process manager        |     Scheduler                    |
|     Memory manager         |     Interrupts and time          |
+---------------------------------------------------------------+
|                   Architecture layer (x86-64)                 |
+===============================================================+
|                           Hardware                            |
+---------------------------------------------------------------+
```

## Terms

| Term | Meaning |
|---|---|
| **Service** | A user process that provides a function to other processes |
| **Object** | A resource managed by the kernel |
| **Capability** | Protected authority to perform specific operations on one object |
| **Handle** | A process's private reference to a capability |
| **Logical ring** | A group of processes with common policy and limits; not a CPU privilege level |

## Principles

1. **Minimal privilege.** A function belongs in the kernel only if user space cannot provide it safely.
2. **Explicit authority.** Every operation on a kernel object needs a valid capability. Identity alone never grants access.
3. **Isolation by default.** Processes share nothing unless sharing is authorized.
4. **Mechanism, not policy.** The kernel provides mechanisms. Services decide policy.
5. **Bounded resources.** Memory used on behalf of a process is counted and limited.
6. **Fault containment.** A failing process does not affect the kernel or unrelated processes.
7. **Stable public interface.** Only the system call interface is public. Internal interfaces may change.

## Privilege

| Level | Contents | Trust |
|---|---|---|
| **Kernel mode** | Kernel only | Fully trusted |
| **User mode** | Services, drivers and applications | Not trusted by the kernel |

User mode enters the kernel only through a system call, a CPU exception or a hardware interrupt. The kernel checks everything it receives from user mode.

## Kernel components

| Component | Responsibility |
|---|---|
| **Architecture layer** | Startup, privilege changes, exception entry, context switches and control of multiple CPUs |
| **Memory manager** | Physical memory, address spaces, and the separation between processes and the kernel |
| **Scheduler** | Running, ready and waiting threads on all CPUs |
| **Interrupts and time** | Hardware interrupts, system time and timers |
| **Device manager** | Finding PCI devices, starting and stopping them, and delivering their interrupts |
| **Capability manager** | Checking, restricting, delegating and revoking access to objects |
| **Process manager** | Creating and ending processes and threads, and recovering their resources |
| **Interprocess communication** | Messages and notifications between processes, and the transfer of capabilities |
| **System call interface** | The only entry point for user requests |

## Objects

Resources that user space can use are kernel objects.

| Object | Represents |
|---|---|
| **Process** | An isolated execution environment |
| **Thread** | A flow of execution that can be scheduled |
| **Memory** | Memory that can be mapped into a process |
| **Endpoint** | A place where a service receives calls |
| **Reply** | The right to answer one call |
| **Notification** | A set of asynchronous events |
| **Spawn permit** | The right to create processes from a memory budget |
| **Logical ring** (planned) | A group of processes with common policy and limits |
| **Device permit** | The right to list and open devices |
| **Device** | Controlled access to one PCI device: its registers, interrupts and memory |

An object stays valid while any operation is using it.

## Processes

- Each process has a private address space, a private set of handles, and one or more threads.
- A process does not need a permanent parent. It keeps running if its creator exits.
- Watching or ending a process requires a capability for it.
- When a process ends, the kernel recovers all its resources.

## Security

The kernel allows an operation only when all of these are true:

1. The process holds a valid capability for the object.
2. The capability includes the required right.
3. The object is in a state that permits the operation.
4. The operation stays within the resource limits.

A process may pass on authority that it holds, if its rights allow this. Passed-on authority never exceeds the original. Revoking it prevents every new use.

Membership in a logical ring does not grant access to another process, object or device.

## Communication

| Form | Use |
|---|---|
| **Synchronous call** | Request and reply between a client and a service |
| **Notification** | Events without data |
| **Shared memory** | Large data between authorized processes |

The kernel does not interpret messages. Services define their own formats.

Shared memory can be taken back at any time. The other process keeps running, but its mapping then shows a private page without the shared data. Memory is also taken back when the process that created it ends.

## Drivers

Drivers are user processes. A driver gets a handle for its own device, and nothing else. From this handle it gets the registers, interrupts, and memory that the device can reach.

- The kernel decides which CPU an interrupt goes to. The next interrupt comes only after the driver has confirmed the last one.
- When a driver ends, the kernel stops its device before the memory of the driver is used again. The device can then be given to a new driver.
- Without an IOMMU, a driver can make its device read or write any memory. Drivers must therefore be trusted until the kernel supports an IOMMU.

## Startup

1. The bootloader loads the kernel and the first user programs.
2. The kernel prepares the first CPU, memory, time and the scheduler.
3. The kernel starts the other CPUs.
4. The kernel creates the first process and gives it its starting capabilities.
5. The first process starts other programs and passes on the authority they need. It may then exit.

## Failures

| Failure | Response |
|---|---|
| Invalid user request | Return an error |
| Fault in a user process | End the process and recover its resources |
| End of a service or driver | Notify the processes that watch it, which may restart it |
| Resource limit reached | Return an error without affecting other processes |
| Internal kernel failure | Stop all CPUs and print diagnostic information |

## Current state

| Area | Version 1 |
|---|---|
| Memory, scheduling, processes and multiple CPUs | Available |
| Capabilities, delegation and revocation | Available |
| Messages and notifications | Available |
| Interrupts and time | Used inside the kernel; programs can read the clock and use deadlines |
| Shared memory between processes | Available |
| User-space drivers and device objects | Available for PCI devices with MSI-X interrupts |
| IOMMU | Planned |
| Logical rings | Planned |
