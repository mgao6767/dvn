loans <- read.csv("loans.csv")
eligible <- subset(loans, year >= 2022)
saveRDS(eligible, "eligible.rds", compress = FALSE)

stopifnot(system2("dvn", c("add", "eligible.rds")) == 0)
stopifnot(system2("dvn", c("commit", "-m", shQuote("Build the loan sample"))) == 0)
