#!/usr/bin/env python3
"""Turn OFAC's SDN list into an Abyss label file (docs/API.md "Labels").

Usage: import-ofac.py sdn.xml > ofac-sdn.csv

Every "Digital Currency Address - XBT" of an entry becomes one row, category "sanctioned".
Tags are matched by local name, so the XML namespace does not matter. The list has addresses
of other chains under that type: what is no Bitcoin address is left out and named on stderr.
"""
import csv
import datetime
import hashlib
import re
import sys
import xml.etree.ElementTree as ET

ID_TYPE = "Digital Currency Address - XBT"
CATEGORY = "sanctioned"
HEADER = ("address", "name", "category", "program", "uid")
# The longest label name Abyss accepts (MAX_LABEL_NAME_CHARS).
MAX_NAME_CHARS = 80
BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
# Version byte, 20-byte hash, 4-byte checksum.
BASE58_ADDRESS_LEN = 25
CHECKSUM_LEN = 4
# Pay to public key hash, pay to script hash.
VERSIONS = (0x00, 0x05)
SEGWIT = re.compile(r"bc1[02-9ac-hj-np-z]{11,71}", re.IGNORECASE)


def local_name(element):
    return element.tag.rsplit("}", 1)[-1]


def children(element, name):
    return [child for child in element if local_name(child) == name]


def one_line(text):
    """`text` with every run of white space, line breaks included, as one space."""
    return " ".join((text or "").split())


def text_of(element, name):
    return next((one_line(child.text) for child in children(element, name)), "")


def publish_date(root):
    """The list's publish date as YYYY-MM-DD."""
    for information in children(root, "publshInformation"):
        text = text_of(information, "Publish_Date")
        try:
            return datetime.datetime.strptime(text, "%m/%d/%Y").date().isoformat()
        except ValueError as error:
            raise ValueError(f"bad publish date {text!r}") from error
    raise ValueError("no publish date")


def is_base58_address(text):
    if not text or any(char not in BASE58 for char in text):
        return False
    number = 0
    for char in text:
        number = number * len(BASE58) + BASE58.index(char)
    if number.bit_length() > 8 * BASE58_ADDRESS_LEN:
        return False
    data = number.to_bytes(BASE58_ADDRESS_LEN, "big")
    body, checksum = data[:-CHECKSUM_LEN], data[-CHECKSUM_LEN:]
    digest = hashlib.sha256(hashlib.sha256(body).digest()).digest()
    return body[0] in VERSIONS and digest[:CHECKSUM_LEN] == checksum


def is_bitcoin_address(text):
    return SEGWIT.fullmatch(text) is not None or is_base58_address(text)


def addresses(entry):
    for id_list in children(entry, "idList"):
        for identity in children(id_list, "id"):
            if text_of(identity, "idType") != ID_TYPE:
                continue
            address = text_of(identity, "idNumber")
            if address:
                yield address


def entry_name(entry):
    parts = (text_of(entry, "firstName"), text_of(entry, "lastName"))
    return " ".join(part for part in parts if part)[:MAX_NAME_CHARS]


def programs(entry):
    return ";".join(
        one_line(program.text)
        for program_list in children(entry, "programList")
        for program in children(program_list, "program")
    )


def rows(root):
    """One row per distinct (address, name), in list order."""
    found = {}
    for entry in children(root, "sdnEntry"):
        name, program, uid = entry_name(entry), programs(entry), text_of(entry, "uid")
        for address in addresses(entry):
            if not is_bitcoin_address(address):
                print(f"import-ofac: entry {uid}: no Bitcoin address: {address}", file=sys.stderr)
                continue
            found.setdefault((address, name), (address, name, CATEGORY, program, uid))
    return list(found.values())


def write(out, published, table):
    count = len({row[0] for row in table})
    out.write(f"# title: OFAC SDN list, published {published} ({count} addresses)\n")
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(HEADER)
    writer.writerows(table)


def main(argv):
    if len(argv) != 2:
        print("usage: import-ofac.py sdn.xml > ofac-sdn.csv", file=sys.stderr)
        return 1
    try:
        root = ET.parse(argv[1]).getroot()
        published = publish_date(root)
    except (OSError, ET.ParseError, LookupError, ValueError) as error:
        print(f"import-ofac: cannot read {argv[1]}: {error}", file=sys.stderr)
        return 1
    sys.stdout.reconfigure(encoding="utf-8", newline="")
    write(sys.stdout, published, rows(root))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
