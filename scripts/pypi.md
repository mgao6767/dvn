# Git for data

Git shows what changed in a script. What did the script change in your data?

dvn shows the rows and columns that changed, keeps the versions you save and restores the exact files. It works locally with CSV, Stata, SAS, SPSS, R, Parquet, Feather and Excel files.

## Try it on two files

```sh
python -m pip install dvn
```

This installs the `dvn` command. Download [patients_old.dta](https://mgao6767.github.io/dvn/samples/patients_old.dta) and [patients_new.dta](https://mgao6767.github.io/dvn/samples/patients_new.dta) into the same folder. In that folder, run

```sh
dvn diff --no-index patients_old.dta patients_new.dta
```

Both files have eight observations. Patient 203 is gone, patient 209 is new and the blood pressure recorded for patient 206 changed from 1380 to 138. The data are fictional. You can run this example without Stata or a repository.

## Keep a version

In a new project, run `dvn init` once. After your script saves the file, run these two commands every time.

```sh
dvn add patients_new.dta
dvn commit -m "Update patients"
```

Use `dvn log` to see the history. Keep a separate backup of data you cannot replace.

[Guide](https://mgao6767.github.io/dvn/) · [30-second demo](https://mgao6767.github.io/dvn/samples/dvn-stata.mp4) · [Source](https://github.com/mgao6767/dvn) · [Report a problem](https://github.com/mgao6767/dvn/issues)
