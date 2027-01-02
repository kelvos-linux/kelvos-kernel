# Security

KelvOS is experimental. Do not use it to protect important systems or data.

## Report a problem

Please do not open a public issue. On this repository's **Security** tab, choose **Report a vulnerability**.

Include what an attacker can do, the steps or program that shows it, and the commit you tested.

## What counts

- A user program that crashes the kernel or runs code in it
- Access to another process or its memory without permission
- Use of a handle without the needed right, or after it was revoked
- Use of more resources than the limit allows

## Known limit: device drivers

KelvOS does not use an IOMMU yet. A program that may start a device, which needs a device handle with the START right, can make that device read and write all memory. Give this right only to programs that you trust as much as the kernel.

## Versions

Only the latest version on the `main` branch gets fixes.
