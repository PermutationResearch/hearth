#!/bin/sh
/bin/busybox mount -t proc proc /proc
/bin/busybox mount -t sysfs sysfs /sys
/bin/busybox ip link set lo up
/bin/busybox ip link set eth0 up
/bin/busybox ip addr add 172.30.77.2/30 dev eth0
echo HEARTH_FIRECRACKER_RUNNER_LISTENING
while true; do
    /bin/busybox nc -l -p 38889 -e /runner-handler
done
