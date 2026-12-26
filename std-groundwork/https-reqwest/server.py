#!/usr/bin/env python3
"""HTTPS servers for httpsreg, good and faulty: server.py DIRECTORY [ADDRESS]

Makes a test CA and certificates in DIRECTORY (new) with openssl, then serves
until stopped. Copy DIRECTORY/ca.pem to the machine under test.
"""
import itertools
import pathlib
import socket
import ssl
import subprocess
import sys
import threading
import time

out = pathlib.Path(sys.argv[1])
address = sys.argv[2] if len(sys.argv) > 2 else '127.0.0.1'
connections = itertools.count(1)


def openssl(*args):
    subprocess.run(['openssl', *map(str, args)], check=True, capture_output=True)


def authority(name):
    openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', 30, '-subj', '/CN=httpsreg ' + name,
            '-keyout', out / f'{name}.key', '-out', out / f'{name}.pem')


def certificate(name, host, ca, start, end):
    (out / f'{name}.ext').write_text(f'subjectAltName=DNS:{host}\nbasicConstraints=CA:FALSE\n')
    openssl('req', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=' + host,
            '-keyout', out / f'{name}.key', '-out', out / f'{name}.csr')
    stamp = lambda days: time.strftime('%Y%m%d%H%M%SZ', time.gmtime(time.time() + days * 86400))
    openssl('x509', '-req', '-in', out / f'{name}.csr', '-CA', out / f'{ca}.pem', '-CAkey', out / f'{ca}.key',
            '-not_before', stamp(start), '-not_after', stamp(end), '-extfile', out / f'{name}.ext',
            '-out', out / f'{name}.pem')


def context(name):
    c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    c.load_cert_chain(out / f'{name}.pem', out / f'{name}.key')
    return c


def answer(s, number):
    s.settimeout(40)
    data = b''
    while True:
        while b'\r\n\r\n' not in data:
            more = s.recv(4096)
            if not more:
                return
            data += more
        request, data = data.split(b'\r\n\r\n', 1)
        path = request.split(b' ')[1].decode()
        if path.startswith('/size/'):
            size = int(path[6:])
            body = (bytes(range(251)) * (size // 251 + 1))[:size]
            s.sendall(f'HTTP/1.1 200 OK\r\nx-connection: {number}\r\ncontent-length: {size}\r\n\r\n'.encode() + body)
            continue
        s.sendall(b'HTTP/1.1 200 OK\r\ncontent-length: 100000\r\n\r\n' + b'x' * 1000)
        if path == '/stall':
            time.sleep(15)
        return


def handle(s, tls, fault):
    number = next(connections)
    try:
        if fault == 'plain':
            s.recv(4096)
            s.sendall(b'HTTP/1.1 400 Bad Request\r\n\r\n')
        elif fault == 'http':
            answer(s, number)
        elif fault == 'close':
            s.recv(4096)
        elif fault == 'silent':
            time.sleep(15)
        else:
            with tls.wrap_socket(s, server_side=True) as t:
                answer(t, number)
    except OSError:
        pass
    finally:
        s.close()


def serve(port, tls=None, fault=None):
    listener = socket.create_server((address, port), backlog=32)
    while True:
        s, _ = listener.accept()
        threading.Thread(target=handle, args=(s, tls, fault), daemon=True).start()


out.mkdir()
authority('ca')
authority('other')
certificate('good', 'good.test', 'ca', -1, 20)
certificate('expired', 'good.test', 'ca', -20, -2)
certificate('name', 'else.test', 'ca', -1, 20)
certificate('foreign', 'good.test', 'other', -1, 20)
openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', 20, '-subj', '/CN=good.test',
        '-addext', 'subjectAltName=DNS:good.test', '-keyout', out / 'self.key', '-out', out / 'self.pem')
old = context('good')
old.minimum_version = old.maximum_version = ssl.TLSVersion.TLSv1_1
servers = [(9440, context('good')), (9441, context('expired')), (9442, context('name')), (9443, context('self')),
           (9444, context('foreign')), (9445, old), (9446, None, 'plain'), (9447, None, 'close'), (9448, None, 'silent'),
           (9451, None, 'http')]
for args in servers:
    threading.Thread(target=serve, args=args, daemon=True).start()
print('serving on', address, flush=True)
threading.Event().wait()
