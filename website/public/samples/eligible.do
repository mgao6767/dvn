import delimited using "loans.csv", clear
keep if year >= 2022
save "eligible.dta", replace

shell dvn add eligible.dta
shell dvn commit -m "Build the loan sample"
