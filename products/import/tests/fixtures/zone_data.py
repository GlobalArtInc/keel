IDN_UNICODE = "\u043f\u0440\u0438\u043c\u0435\u0440.example"
IDN = IDN_UNICODE.encode("idna").decode("ascii")
HEX = "0123456789abcdef" * 4
MASTERS = ("198.51.100.7", "198.51.100.17")
UNLISTED = "unlisted.example.net"


BIND = {
    "example.org": r"""
|; fixture zone
|$TTL 3600
|$ORIGIN example.org.
SOA|@ IN SOA ns1.example.org. hostmaster.example.org. (
    2024010101 ; serial
    10800 ; refresh
    3600 ; retry
    604800 ; expire
    3600 ) ; minimum
NS|@ IN NS ns1.example.org.
NS|       IN NS ns2.example.net.
A|ns1 IN A 192.0.2.53
A|@ 300 IN A 192.0.2.10 ; apex
AAAA|@ IN AAAA 2001:db8::10
A|www IN A 192.0.2.10
AAAA|    IN 600 AAAA 2001:db8::11
CNAME|ftp IN CNAME www
CNAME|blog 600 IN CNAME www.example.org.
MX|@ IN MX 10 mail
MX|@ IN MX 20 mail2.example.com.
A|mail IN A 192.0.2.25
TXT|@ IN TXT "v=spf1 mx ip4:192.0.2.0/24 -all"
TXT|selector._domainkey IN TXT ( "v=DKIM1; k=rsa; "
    "p=MIIBIjANBgkq" "hkiG9w0BAQEFAAOC" ) ; split key
TXT|esc IN TXT "say \"hi\"" "back\\slash" "tab\009end" "semi;colon"
SRV|_sip._tcp IN SRV 10 60 5060 sip
SRV|_xmpp._tcp 3600 IN SRV 5 0 5222 xmpp.example.com.
A|sip IN A 192.0.2.30
CAA|@ IN CAA 0 issue "letsencrypt.org"
CAA|@ IN CAA 0 iodef "mailto:security@example.org"
NS|lab IN NS ns1.lab
NS|lab IN NS ns2.lab.example.org.
A|ns1.lab IN A 192.0.2.54
A|ns2.lab IN A 192.0.2.55
|$ORIGIN sub.example.org.
A|host IN A 192.0.2.56
|$ORIGIN example.org.
PTR|ptr IN PTR www
TLSA|_443._tcp.www IN TLSA 3 1 1 @HEX@
SSHFP|sshhost IN SSHFP 4 2 @HEX@
NAPTR|@ IN NAPTR 100 10 "u" "E2U+sip" "!^.*$!sip:info@example.org!" .
""",
    "example.com": r"""
|$TTL 1h
SOA|example.com. 3600 IN SOA ns1.example.com. hostmaster.example.com. 2024010102 3h 1h 1w 1h
NS|example.com. IN NS ns1.example.com.
NS|example.com. IN NS ns2.example.com.
A|ns1.example.com. IN A 198.51.100.53
A|ns2.example.com. IN A 198.51.100.54
A|example.com. 5 IN A 198.51.100.10
A|long.example.com. 1000000 IN A 198.51.100.11
AAAA|example.com. IN AAAA 2001:db8:1::10
MX|example.com. IN MX 10 mail.example.com.
A|mail.example.com. IN A 198.51.100.25
TXT|example.com. IN TXT "site-verification=fixture"
CNAME|www.example.com. IN CNAME example.com.
CNAME|conflict.example.com. IN CNAME www.example.com.
TXT|conflict.example.com. IN TXT "beside a cname"
CAA|example.com. IN CAA 0 issue ";"
""",
    "example.net": r"""
|$TTL 86400
SOA|@ IN SOA ns1.example.net. hostmaster.example.net. 2024010103 7200 900 1209600 86400
NS|@ IN NS ns1.example.net.
A|ns1 IN A 203.0.113.53
A|@ IN A 203.0.113.10
MX|@ IN MX 5 mail
A|mail IN A 203.0.113.25
|$INCLUDE "example.net.inc"
""",
    "zone.example": r"""
SOA|@ SOA ns1 hostmaster 1 7200 900 1209600 300
NS|@ NS ns1
A|ns1 A 192.0.2.60
A|WWW IN A 192.0.2.61
AAAA|www AAAA 2001:db8:2::61
A|*.wild A 192.0.2.62
TXT|@ TXT "caf\195\169"
""",
    IDN: r"""
|$ORIGIN @IDN@.
|$TTL 3600
SOA|@ IN SOA ns1 hostmaster 2024010105 7200 900 1209600 3600
NS|@ IN NS ns1
A|ns1 IN A 192.0.2.70
A|@ IN A 192.0.2.71
CNAME|www IN CNAME @
""",
}
BIND_EXTRA = {
    "example.net.inc": "extra IN A 203.0.113.77\n",
    UNLISTED + ".zone": "$TTL 3600\n@ IN SOA ns1 hostmaster 1 7200 900 1209600 300\n@ IN NS ns1\nns1 IN A 203.0.113.99\n",
}
NAMED = {
    "etc/bind/named.conf": 'options {\n    directory "/var/cache/bind";\n    recursion no;\n};\n'
    "// zones\ninclude \"/etc/bind/named.conf.local\";\n",
    "etc/bind/named.conf.local": '/* disabled\nzone "commented.example.net" { type master; file "commented.zone"; };\n*/\n'
    'zone "example.org" { type master; file "example.org.zone"; };\n'
    'zone "example.com" {\n    type master;\n    file "example.com.zone";\n    allow-transfer { 198.51.100.8; };\n};\n'
    'zone "example.net" { type master; file "example.net.zone"; };\n'
    'include "/etc/bind/zones.d/extra.conf";\n',
    "etc/bind/zones.d/extra.conf": 'zone "zone.example" { type master; file "zone.example.zone"; };\n'
    'zone "%s" { type master; file "%s.zone"; };\n' % (IDN, IDN)
    + 'zone "replica.example" { type slave; masters { %s; %s; }; file "slaves/replica.example.db"; };\n' % MASTERS
    + 'zone "%s" { type master; file "%s.zone"; };\n' % (UNLISTED, UNLISTED),
}

PDNS = {
    "example.org": r"""
example.org|SOA|ns1.example.org hostmaster.example.org 2024010101 10800 3600 604800 3600
example.org|NS|ns1.example.org
example.org|NS|ns2.example.net
ns1.example.org|A|192.0.2.53
example.org|A|192.0.2.10|300
example.org|AAAA|2001:db8::10
www.example.org|A|192.0.2.10
WWW2.Example.org|A|192.0.2.12
ftp.example.org|CNAME|www.example.org
blog.example.org.|CNAME|www.example.org.|600
example.org|MX|mail.example.org||10
example.org|MX|20 mail2.example.com.
mail.example.org|A|192.0.2.25
example.org|TXT|"v=spf1 mx ip4:192.0.2.0/24 -all"
selector._domainkey.example.org|TXT|"v=DKIM1; k=rsa; " "p=MIIBIjANBgkq" "hkiG9w0BAQEFAAOC"
esc.example.org|TXT|"say \"hi\"" "back\\slash"
_sip._tcp.example.org|SRV|60 5060 sip.example.org||10
_xmpp._tcp.example.org|SRV|5 0 5222 xmpp.example.com.
sip.example.org|A|192.0.2.30
example.org|CAA|0 issue "letsencrypt.org"
lab.example.org|NS|ns1.lab.example.org
lab.example.org|NS|ns2.lab.example.org.
ns1.lab.example.org|A|192.0.2.54
ns2.lab.example.org|A|192.0.2.55
old.example.org|A|192.0.2.57|||1
fast.example.org|A|192.0.2.58|5
slow.example.org|A|192.0.2.59|1000000
empty.example.org||
outside.example.net|A|198.51.100.99
ptr.example.org|PTR|www.example.org
_443._tcp.www.example.org|TLSA|3 1 1 @HEX@
sshhost.example.org|SSHFP|4 2 @HEX@
example.org|NAPTR|100 10 "u" "E2U+sip" "!^.*$!sip:info@example.org!" .
""",
    "example.com": r"""
example.com|SOA|ns1.example.com hostmaster.example.com 2024010102 10800 3600 604800 3600
example.com|NS|ns1.example.com
example.com|NS|ns2.example.com
ns1.example.com|A|198.51.100.53
example.com|A|198.51.100.10
example.com|AAAA|2001:db8:1::10
example.com|MX|mail.example.com||10
mail.example.com|A|198.51.100.25
example.com|TXT|"site-verification=fixture"
www.example.com|CNAME|example.com
example.com|CAA|0 issue ";"
""",
    "example.net": r"""
example.net|SOA|ns1.example.net hostmaster.example.net 2024010103 7200 900 1209600 86400
example.net|NS|ns1.example.net
example.net|A|203.0.113.10
example.net|MX|10 mail.example.net.
mail.example.net|A|203.0.113.25
""",
    "zone.example": r"""
zone.example|SOA|ns1.zone.example hostmaster.zone.example 1 7200 900 1209600 300
zone.example|NS|ns1.zone.example
ns1.zone.example|A|192.0.2.60
zone.example|TXT|"caf@E9@"
""",
    IDN: r"""
@IDN@|SOA|ns1.@IDN@ hostmaster.@IDN@ 2024010105 7200 900 1209600 3600
@IDN@|NS|ns1.@IDN@
@IDN@|A|192.0.2.71
www.@IDN@|CNAME|@IDN@
""",
    "replica.example": r"""
replica.example|SOA|ns1.replica.example hostmaster.replica.example 7 7200 900 1209600 300
replica.example|NS|ns1.replica.example
replica.example|A|192.0.2.80
""",
    UNLISTED: r"""
unlisted.example.net|SOA|ns1.example.net hostmaster.example.net 1 7200 900 1209600 300
unlisted.example.net|A|203.0.113.99
""",
}
