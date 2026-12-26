libname out ".";
data out.eligible;
    infile "loans.csv" dsd firstobs=2;
    input loan state :$2. year amount rate;
    if year >= 2022;
run;
libname out clear;
