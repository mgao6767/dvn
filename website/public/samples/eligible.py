import csv
import subprocess

with open("loans.csv", newline="") as source, open("eligible.csv", "w", newline="") as output:
    rows = csv.DictReader(source)
    writer = csv.DictWriter(output, fieldnames=rows.fieldnames)
    writer.writeheader()
    for row in rows:
        year = int(row["year"])
        if year >= 2022:
            writer.writerow(row)

subprocess.run(["dvn", "add", "eligible.csv"], check=True)
subprocess.run(["dvn", "commit", "-m", "Build the loan sample"], check=True)
