#!/bin/sh
# Two real FTPS servers for tests/remote_storage.rs (CI ubuntu job only):
# vsftpd on 127.0.0.1 with explicit TLS (AUTH TLS) on port 2121 and implicit
# TLS on port 2990. Both refuse plaintext logins AND plaintext data
# connections (force_local_*_ssl), so a passing test proves the data channel
# was encrypted (PBSZ/PROT P). rclone's own `serve ftp` cannot stand in: it
# answers PBSZ with 550, so no TLS client gets past login.
#
# The account is a throwaway on an ephemeral runner; the name and password
# match the FTP_USER / FTP_PASSWORD constants in the test suite.
# Usage: scripts/ci-ftps-servers.sh <dir>   (writes <dir>/cert.pem)
set -eux
dir=$1
user=vaultline-backup
password=ftp-Pa55-word-UNIQUE-7731

mkdir -p "$dir"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=127.0.0.1 \
    -addext subjectAltName=IP:127.0.0.1 \
    -keyout "$dir/key.pem" -out "$dir/cert.pem"

sudo useradd --create-home --shell /bin/sh "$user"
echo "$user:$password" | sudo chpasswd
sudo mkdir -p /var/run/vsftpd/empty

for mode in explicit implicit; do
    if [ "$mode" = implicit ]; then port=2990 implicit=YES pasv=41000; else port=2121 implicit=NO pasv=40000; fi
    cat > "$dir/$mode.conf" <<EOF
listen=YES
listen_address=127.0.0.1
listen_port=$port
background=YES
anonymous_enable=NO
local_enable=YES
write_enable=YES
local_umask=022
pam_service_name=vsftpd
seccomp_sandbox=NO
pasv_enable=YES
pasv_address=127.0.0.1
pasv_min_port=$pasv
pasv_max_port=$((pasv + 50))
ssl_enable=YES
implicit_ssl=$implicit
force_local_logins_ssl=YES
force_local_data_ssl=YES
require_ssl_reuse=NO
ssl_ciphers=HIGH
rsa_cert_file=$dir/cert.pem
rsa_private_key_file=$dir/key.pem
EOF
    # vsftpd refuses a config file not owned by the user running it (root).
    sudo chown root:root "$dir/$mode.conf"
    # vsftpd reports startup errors ("500 OOPS: ...") on fd 0, its control
    # channel, so fd 0 and the output go to a log that is printed on failure.
    if ! sudo vsftpd "$dir/$mode.conf" >"$dir/$mode.log" 2>&1 0>&1; then
        cat "$dir/$mode.log" >&2
        exit 1
    fi
done

# Both must be listening before the tests start.
for port in 2121 2990; do
    i=0
    until nc -z 127.0.0.1 "$port"; do
        i=$((i + 1))
        if [ "$i" -gt 50 ]; then
            echo "vsftpd did not listen on $port" >&2
            cat "$dir"/*.log >&2
            exit 1
        fi
        sleep 0.2
    done
done
echo "vsftpd FTPS servers: explicit 127.0.0.1:2121, implicit 127.0.0.1:2990"
