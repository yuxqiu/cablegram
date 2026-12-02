# USB topology on Linux, and how to read its names

How Linux arranges USB devices in sysfs, how to read names such as `3-5:1.0`, and where USB-C fits. The naming rules are checked against Linux v6.18 (sources at the end). The example machine is made up but typical.

## The layers, from the top down

- **Host controller**: the chip that runs USB, usually an xHCI controller on PCI.
- **Bus**: one numbered tree of USB devices. An xHCI controller registers **two buses**, one for USB 2 (up to 480 Mb/s) and one for USB 3, because USB 2 and USB 3 run on separate wires.
- **Root hub** (`usbN`): a virtual hub that stands for the controller's own sockets. Its `maxchild` attribute is its number of ports.
- **Port** (`usbN-portM`): one downstream socket of a hub. Its `connect_type` says how it is wired: `hotplug` (a socket you can plug into), `hardwired` (a built-in device such as the camera), `not used`, or `unknown` when the firmware doesn't say (`connect_type_show`, drivers/usb/core/port.c).
- **Device**: anything attached to a port. A **hub** is a device too, with ports of its own, which is how the tree grows deeper.
- **Configuration**: a device's operating mode. A device almost always has one, number 1.
- **Interface**: one function inside a configuration, such as the video part of a webcam. Each interface gets its own driver.
- **Endpoint**: a data pipe inside an interface (`ep_XX` directories). Rarely needed.

An example machine:

```
PCI xHCI controller
├── usb3  root hub, USB 2 bus, 10 ports
│   └── 3-0:1.0  the root hub's own interface (class 09, hub); holds its ports
│       ├── usb3-port2 (hotplug)   → 3-2    a hub
│       │                             └── 3-2.1  a USB stick → 3-2.1:1.0 (class 08)
│       ├── usb3-port5 (hardwired) → 3-5    the built-in camera
│       │                             └── 3-5:1.0 … 3-5:1.3 (class 0e, video)
│       └── usb3-port6 (hotplug)   … empty
└── usb4  root hub, USB 3 bus, 2 ports
    └── 4-0:1.0 → usb4-port1, usb4-port2
```

A USB 2 port and a USB 3 port can be the two halves of one physical socket. The kernel links them with a `peer` symlink, for example `usb3-port6/peer` → `usb4-port1` (`port.c`).

## Where the class lives

A **class** is a standard code for what a device or interface is: `08` mass storage, `09` hub, `0e` video, `ff` vendor-specific (`include/uapi/linux/usb/ch9.h`). It can be set in two places:

- `bDeviceClass`, in the device descriptor: one per device. Hubs set it to `09`.
- `bInterfaceClass`, in each interface descriptor. Drivers match on this one.

A `bDeviceClass` of `00` means "the class is set per interface", and composite devices often use `ef` (miscellaneous) with the same meaning. So to recognise a USB stick, check its interfaces for `08`, not the device. cablegram does this.

## Reading the names

| Name | Meaning | Kernel format |
|---|---|---|
| `usb3` | the root hub of bus 3 | `usb.c`: `"usb%d"` |
| `3-5` | bus 3, root port 5 | `usb.c`: `"%d-%s"`, bus number and device path |
| `3-5.2` | port 2 of the hub on `3-5` | device path `"%s.%d"`: the parent's path, `.`, the port |
| `3-5.2.4` | port 4 of the next hub down | the same rule, one level deeper |
| `3-5:1.0` | device `3-5`, configuration 1, interface 0 | `message.c`: `"%d-%s:%d.%d"` |
| `3-0:1.0` | the root hub's own interface (its device path is `0`) | the same rule; it holds the `usb3-portN` directories |
| `usb3-port5` | port 5 of hub `usb3` | `port.c`: `"%s-port%d"` |

So a name reads `bus-port.port.port:configuration.interface`. A dash follows the bus, a dot separates hub levels, and a colon starts the configuration and interface. A name with a colon is an interface, not a device.

Two symlinks join a device and its port (`hub.c`, `usb_new_device`):

- `3-5/port` → `../3-0:1.0/usb3-port5`
- `usb3-port5/device` → `../../3-5`

**A name records where a device is plugged in, not which device it is.** Move it to another socket and its name changes. A USB 3 stick that falls back to USB 2 moves to the USB 2 bus, for example from `4-1` to `3-6`. To identify a device itself, use `idVendor`, `idProduct` and `serial`. cablegram's `DeviceId::Usb { bus_port }` uses the name because a device only needs to keep its identity while it stays in the same socket.

## Where USB-C fits

A USB-C socket appears as `/sys/class/typec/portN`. That directory comes from a different subsystem, USB-C and power delivery (through UCSI firmware on most laptops). It describes the cable's orientation, power and roles, not USB data, and it is **not part of the USB tree above**.

Behind one USB-C socket there are usually:

- a USB 2 root port, such as `usb1-port2`
- a USB 3 root port, such as `usb2-port2`, which may be on another controller, and then is not its `peer` (docs/port-mapping.md)
- possibly a USB4/Thunderbolt port. Thunderbolt routers use their own names, `<domain>-<route in hex>`: the host router is `0-0`, and a dock one cable away might be `0-1` (`drivers/thunderbolt/switch.c`, `"%u-%llx"`).

The only link the kernel gives between the two worlds is a `connector` symlink on a USB port (or a USB4 port), pointing at the Type-C port (`port.c`, `"connector"`). The kernel creates it only when the firmware's ACPI data matches. Without it, nothing says which socket a device on a root-hub port came through, which is why cablegram uses plug timing for those, and else the root-hub port's own USB socket (docs/port-mapping.md). A device behind a hub needs no guess of its own: it came through the same socket as the device on the root-hub port above it, such as `3-2` for `3-2.1`.

## Sources

Linux v6.18: `drivers/usb/core/usb.c` (device names), `drivers/usb/core/message.c` (interface names), `drivers/usb/core/port.c` (port names, `peer`, `connector`), `drivers/usb/core/hub.c` (`port` and `device` links), `include/uapi/linux/usb/ch9.h` (class codes), `drivers/thunderbolt/switch.c` (router names).
