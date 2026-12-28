"""Tests for scripts/import-ofac.py, run on synthetic XML. Never touches the network."""
import csv
import io
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from xml.sax.saxutils import escape

SCRIPT = Path(__file__).resolve().with_name("import-ofac.py")
NAMESPACE = "https://sanctionslistservice.ofac.treas.gov/api/PublicationPreview/exports/XML"
XBT = "Digital Currency Address - XBT"
ADDRESS = "1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry"
OTHER = "3C9sAKXrBVpJVe3b738yik4LPHpPmceBgd"


def entry(uid, last, ids, first=None, programs=("CYBER2",)):
    first_tag = f"<firstName>{escape(first)}</firstName>" if first else ""
    program_tags = "".join(f"<program>{escape(p)}</program>" for p in programs)
    id_tags = "".join(
        f"<id><uid>1</uid><idType>{escape(kind)}</idType><idNumber>{escape(number)}</idNumber></id>"
        for kind, number in ids
    )
    return (
        f"<sdnEntry><uid>{uid}</uid>{first_tag}<lastName>{escape(last)}</lastName>"
        f"<programList>{program_tags}</programList><idList>{id_tags}</idList></sdnEntry>"
    )


def document(entries, date="11/26/2026", namespace=None):
    xmlns = f' xmlns="{namespace}"' if namespace else ""
    published = f"<Publish_Date>{date}</Publish_Date>" if date is not None else ""
    return (
        f'<?xml version="1.0"?><sdnList{xmlns}><publshInformation>{published}'
        f"<Record_Count>{len(entries)}</Record_Count></publshInformation>{''.join(entries)}</sdnList>"
    )


class ImportOfacTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(dir=SCRIPT.parent.parent, prefix=".ofac-test-")
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)

    def run_script(self, *args):
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args], capture_output=True, encoding="utf-8", check=False
        )

    def convert(self, xml):
        path = self.directory / "sdn.xml"
        path.write_text(xml, encoding="utf-8")
        return self.run_script(str(path))

    def rows(self, xml):
        result = self.convert(xml)
        self.assertEqual(result.returncode, 0, result.stderr)
        title, _, body = result.stdout.partition("\n")
        return title, list(csv.reader(io.StringIO(body)))

    def test_writes_title_header_and_one_row_per_address(self):
        title, rows = self.rows(document([entry(7, "GARANTEX", [(XBT, f"  {ADDRESS} \n")])]))
        self.assertEqual(title, "# title: OFAC SDN list, published 2026-11-26 (1 addresses)")
        self.assertEqual(rows[0], ["address", "name", "category", "program", "uid"])
        self.assertEqual(rows[1:], [[ADDRESS, "GARANTEX", "sanctioned", "CYBER2", "7"]])

    def test_reads_a_namespaced_document_like_a_plain_one(self):
        entries = [entry(7, "GARANTEX", [(XBT, ADDRESS)])]
        plain = self.convert(document(entries)).stdout
        namespaced = self.convert(document(entries, namespace=NAMESPACE)).stdout
        self.assertIn(ADDRESS, plain)
        self.assertEqual(namespaced, plain)

    def test_leaves_out_and_names_an_address_of_another_chain(self):
        # Entry 45404 of the real list has a TRON address among its Bitcoin ones.
        tron, mistyped = "TUCsTq7TofTCJRRoHk6RvhMoS2mJLm5Yzq", ADDRESS[:-1] + "z"
        segwit = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
        ids = [(XBT, a) for a in (tron, mistyped, ADDRESS, segwit)]
        result = self.convert(document([entry(45404, "WANG", ids)]))
        self.assertEqual(result.returncode, 0)
        self.assertIn("(2 addresses)", result.stdout)
        self.assertIn(ADDRESS, result.stdout)
        self.assertIn(segwit, result.stdout)
        for left_out in (tron, mistyped):
            self.assertNotIn(left_out, result.stdout)
            self.assertIn(left_out, result.stderr)

    def test_ignores_other_currencies_and_other_ids(self):
        ids = [
            ("Digital Currency Address - ETH", "0xabc"),
            ("Digital Currency Address - XMR", "4abc"),
            ("Passport", "123"),
            (XBT, "   "),
        ]
        title, rows = self.rows(document([entry(7, "X", ids)]))
        self.assertIn("(0 addresses)", title)
        self.assertEqual(len(rows), 1)

    def test_names_individuals_first_name_first(self):
        _, rows = self.rows(document([entry(7, "DOE", [(XBT, ADDRESS)], first="Jane")]))
        self.assertEqual(rows[1][1], "Jane DOE")

    def test_keeps_one_row_per_distinct_address_and_name(self):
        entries = [
            entry(1, "A", [(XBT, ADDRESS), (XBT, ADDRESS), (XBT, OTHER)]),
            entry(2, "A", [(XBT, ADDRESS)]),
            entry(3, "B", [(XBT, ADDRESS)]),
        ]
        title, rows = self.rows(document(entries))
        self.assertIn("(2 addresses)", title)
        got = [(row[0], row[1], row[4]) for row in rows[1:]]
        self.assertEqual(got, [(ADDRESS, "A", "1"), (OTHER, "A", "1"), (ADDRESS, "B", "3")])

    def test_quotes_commas_quotes_and_joins_programs(self):
        name = 'ACME, "THE" LTD'
        _, rows = self.rows(document([entry(7, name, [(XBT, ADDRESS)], programs=("A", "B"))]))
        self.assertEqual((rows[1][1], rows[1][3]), (name, "A;B"))

    def test_keeps_a_name_on_one_line_and_within_the_label_limit(self):
        xml = document([entry(7, "LONG\n  NAME " + "x" * 100, [(XBT, ADDRESS)])])
        _, rows = self.rows(xml)
        self.assertEqual(rows[1][1], ("LONG NAME " + "x" * 100)[:80])

    def test_converts_the_publish_date(self):
        title, _ = self.rows(document([], date="01/05/2027"))
        self.assertIn("published 2027-01-05 (0 addresses)", title)

    def assert_fails(self, result, message):
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn(message, result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_fails_without_a_publish_date(self):
        self.assert_fails(self.convert(document([], date=None)), "publish date")
        self.assert_fails(self.convert(document([], date="yesterday")), "publish date")

    def test_fails_on_an_unreadable_file(self):
        self.assert_fails(self.run_script(str(self.directory / "missing.xml")), "cannot read")
        self.assert_fails(self.convert("<sdnList><sdnEntry>"), "cannot read")
        self.assert_fails(self.convert('<?xml version="1.0" encoding="nope"?><a/>'), "cannot read")

    def test_fails_without_exactly_one_argument(self):
        self.assert_fails(self.run_script(), "usage")


if __name__ == "__main__":
    unittest.main()
