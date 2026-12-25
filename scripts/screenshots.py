"""Draw the terminal pictures of the README from what dvn really prints.

python scripts/screenshots.py target/release/dvn    # needs git and pandas

All data is generated, and the same on every run. The pictures go to docs/images.
"""

import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
from html import escape
from pathlib import Path

import pandas as pd

IMAGES = Path(__file__).resolve().parent.parent / "docs" / "images"
WIDTH = 114  # characters in a line
CELL, LINE, LEFT, TOP = 7.4, 21, 24, 66
STYLES = {
    "1": ' fill="#fff" font-weight="700"',
    "2": ' fill="#8b949e"',
    "31": ' fill="#ff7b72"',
    "32": ' fill="#56d364"',
    "33": ' fill="#e3b341"',
}
STATES = ["CA", "FL", "IL", "MA", "NJ", "NY", "OH", "PA", "TX", "WA"]


def draw(name: str, about: str, text: str) -> None:
    lines = text.rstrip("\n").split("\n")
    height = TOP + LINE * (len(lines) - 1) + 23
    width = round(2 * LEFT + CELL * WIDTH)
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-label="{escape(about)}">',
        f'  <rect x=".5" y=".5" width="{width - 1}" height="{height - 1}" rx="10" fill="#0d1117" stroke="#30363d"/>',
        '  <circle cx="24" cy="20" r="6" fill="#ff5f57"/><circle cx="44" cy="20" r="6" fill="#febc2e"/>'
        '<circle cx="64" cy="20" r="6" fill="#28c840"/>',
        '  <g font-family="ui-monospace,SFMono-Regular,Consolas,Menlo,monospace" font-size="12.5" fill="#c9d1d9">',
    ]
    for row, line in enumerate(lines):
        column, style, spans = 0, "", []
        for part in re.split(r"(\x1b\[\d*m)", line):
            if code := re.fullmatch(r"\x1b\[(\d*)m", part):
                style = STYLES.get(code[1], "")
                continue
            # Every word has its place, so the columns stand straight in any font.
            for word in re.finditer(r"\S+(?: \S+)*", part):
                x, length = LEFT + CELL * (column + word.start()), CELL * len(word[0])
                spans.append(f'<tspan x="{x:.1f}" textLength="{length:.1f}"{style}>{escape(word[0])}</tspan>')
            column += len(part)
        assert column <= WIDTH, f"{name}: a line has {column} characters: {line}"
        if spans:
            out.append(f'  <text y="{TOP + LINE * row}">{"".join(spans)}</text>')
    out += ["  </g>", "</svg>", ""]
    (IMAGES / f"{name}.svg").write_text("\n".join(out), encoding="utf-8", newline="\n")


def loans() -> pd.DataFrame:
    r, rows = random.Random(1), []
    for loan in range(100001, 110001):
        state, amount = r.choice(STATES), r.randrange(80, 900) * 1000
        rows += [(loan, state, year, amount, round(r.uniform(2.6, 7.4), 2)) for year in range(2019, 2025)]
    return pd.DataFrame(rows, columns=["loan", "state", "year", "amount", "rate"])


def main() -> None:
    program = Path(sys.argv[1]).resolve()
    program = program if program.exists() else program.with_suffix(".exe")
    with tempfile.TemporaryDirectory(prefix="dvn-shots-") as folder:
        top = Path(folder)
        paper = top / "paper"
        for new in (top / "bin", paper / "data"):
            new.mkdir(parents=True)
        shutil.copy(program, top / "bin" / f"dvn{program.suffix}")
        (top / "config").write_text("[user]\nname = a\nemail = a@example.org\n[core]\nautocrlf = false\n")
        env = os.environ | {
            "PATH": f"{top / 'bin'}{os.pathsep}{os.environ['PATH']}",
            "GIT_CONFIG_GLOBAL": str(top / "config"),
            "GIT_CONFIG_NOSYSTEM": "1",
            "COLUMNS": str(WIDTH),
        }

        def run(command: str, shown: str | None = None) -> str:
            done = subprocess.run(
                command, cwd=paper, env=env, shell=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT
            )
            text = done.stdout.decode().replace("\r\n", "\n")
            assert done.returncode == 0, f"{command}\n{text}"
            return f"\x1b[32m$\x1b[0m {shown or command}\n{text}"

        def write(table: pd.DataFrame) -> None:
            text = table.to_csv(index=False, float_format="%.2f", lineterminator="\n")
            (paper / "data" / "loans.csv").write_text(text, newline="\n")

        colour = f"--color always --width {WIDTH}"
        first = loans()
        write(first)
        for command in ("git init -q -b main", "dvn init", "dvn add data", 'dvn commit -m "Raw extract"', "dvn git on"):
            run(command)
        run("git add -A")
        run('git commit -q -m "Raw extract"')

        # Two corrected rates, a row less, a row more, and a new variable.
        table = first.copy()
        table.loc[1204, "rate"] = 4.15
        table.loc[30017, "rate"] = 3.95
        extra = pd.DataFrame([(108667, "WA", 2025, 412000, 5.10)], columns=table.columns)
        table = pd.concat([table[:41999], table[42000:52000], extra, table[52000:]], ignore_index=True)
        table["ltv"] = ((350 + table.loan * 7919 % 600) / 1000).round(2)
        write(table)
        draw(
            "diff",
            "dvn diff lists two corrected rates, one removed row, one added row and a new column among 60,000 rows",
            run(f"dvn diff {colour}", "dvn diff"),
        )
        run('dvn commit -m "Correct rates, add loan-to-value"')
        run('git commit -q -a -m "Correct rates, add loan-to-value"')

        run("git switch -q -c robustness")
        write(table.drop(index=[4, 7777, 40000]))
        run('dvn commit -m "Without outliers"')
        run('git commit -q -a -m "Without outliers"')
        run("git switch -q main")
        switch = run("git switch robustness")
        draw(
            "git",
            "git switch brings the data of the branch, and git diff main shows the three rows that are missing in it",
            switch + "\n" + run("git -c color.ui=always diff main", "git diff main"),
        )

        table["state"] = table["state"].astype(str)
        table.to_stata(paper / "loans.dta", write_index=False, version=118)
        draw(
            "show",
            "dvn show prints the columns and the first rows of a Stata file",
            run(f"dvn show loans.dta --limit 6 {colour}", "dvn show loans.dta --limit 6"),
        )


main()
