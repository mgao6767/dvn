---
title: Share a repository over HTTPS, with nginx or Apache
description: Host a dvn repository behind your web server, so that co-authors clone it and push to it with a user name and a password, as they do with Git over HTTPS.
---

Your group wants one shared repository that everybody pushes to, and not everybody has an `ssh` account on the same machine. A web server that the group already runs can do it: it checks who comes in, with a user name and a password, and starts dvn for each request. This is how Git works over HTTPS as well.

This page is for the person who runs the web server. Everybody else only needs [the address](#what-your-co-authors-do).

Nothing of dvn keeps running on the server. The web server starts the program `dvn http-backend` for one request, and the program ends when the request is answered, as `git http-backend` does for Git. dvn opens no port and keeps no passwords. The web server does both.

You need a machine with nginx or Apache, an address with `https`, and [dvn installed](/start/install/) on it.

## 1. Make the folder and the repository

All repositories go below one folder. The web server must be able to write there, so make them as the user that it runs as. On Debian and Ubuntu that user is `www-data`.

```sh
sudo mkdir -p /srv/dvn
sudo chown www-data: /srv/dvn
sudo -u www-data dvn init --bare /srv/dvn/loans.dvn
```

## 2. Give the web server one program to start

A web server starts a program by its path, without words after it. Write this file as `/usr/local/bin/dvn-http-backend`, with the path at which dvn is on your machine:

```sh
#!/bin/sh
exec /usr/local/bin/dvn http-backend
```

```sh
sudo chmod +x /usr/local/bin/dvn-http-backend
```

## 3. Make the logins

The file of the logins is the one that nginx and Apache both read. `htpasswd` comes with the package `apache2-utils`, or `httpd-tools`.

```sh
sudo htpasswd -c /etc/dvn.htpasswd ann
sudo htpasswd /etc/dvn.htpasswd ben
```

## 4. Tell the web server

### nginx

nginx starts programs through `fcgiwrap`, which is a package of its own. Put this into the `server` block that has your certificate:

```nginx
location ~ ^/dvn(/.*)$ {
    auth_basic           "dvn";
    auth_basic_user_file /etc/dvn.htpasswd;

    client_max_body_size 128m;

    include              fastcgi_params;
    fastcgi_param        SCRIPT_FILENAME  /usr/local/bin/dvn-http-backend;
    fastcgi_param        DVN_PROJECT_ROOT /srv/dvn;
    fastcgi_param        PATH_INFO        $1;
    fastcgi_param        REMOTE_USER      $remote_user;
    fastcgi_read_timeout 600s;
    fastcgi_pass         unix:/run/fcgiwrap.socket;
}
```

### Apache

Apache needs its modules for CGI, which on Debian and Ubuntu `sudo a2enmod cgi` turns on. Put this into the virtual host that has your certificate:

```apache
SetEnv DVN_PROJECT_ROOT /srv/dvn
ScriptAlias /dvn/ /usr/local/bin/dvn-http-backend/

<Location /dvn/>
    AuthType Basic
    AuthName "dvn"
    AuthUserFile /etc/dvn.htpasswd
    Require valid-user
</Location>
```

Load the new configuration, with `sudo systemctl reload nginx` or `sudo systemctl reload apache2`.

What the lines say is the same in both:

| Line | What it is for |
|---|---|
| `DVN_PROJECT_ROOT` | The folder of the repositories. dvn reaches nothing outside it, whatever an address says |
| the login | The web server asks for it and checks it. dvn takes a push only when the web server says who it is from |
| `REMOTE_USER` | How nginx says who it is from. Apache says it without a line |
| `client_max_body_size` | dvn sends a large push in pieces of at most about 64 MiB. nginx takes 1 MiB unless it is told otherwise, and Apache takes enough |

## What your co-authors do

The address is that of your server, `/dvn/`, and the path of the repository below the folder:

```sh
dvn clone https://data.example.org/dvn/loans.dvn loans
```

In a project that exists already, name the address and push:

```sh
dvn remote add origin https://data.example.org/dvn/loans.dvn
dvn push -u origin main
```

The first time, they are asked for the user name and the password. The question comes from Git, which dvn asks for the login, so [Git has to be installed](https://git-scm.com/downloads) on their computer. Git uses the same credential settings as for code. Depending on those settings it may ask again. dvn itself stores no password and never shows one.

From then on `dvn push` and `dvn pull` work as with [any shared repository](/guide/coauthors/). Two people who push at the same time do not harm each other: the second one is told that there are new versions and pulls first.

## Let everybody read

To publish the data to everybody and let only your group push, ask for the login only where a push comes in: for addresses that end in `/dvn-receive-pack`, and for those with `service=dvn-receive-pack` after the question mark. The manual of `git http-backend` shows how for Git, and the same lines work with `dvn` in place of `git`. Without a login that the web server checked, dvn takes no push.

## If something goes wrong

**dvn says `login-required`.** The server asked for a login and dvn had none to send. Either Git is not installed on that computer, or the address starts with `http://`. dvn sends a password over `https` only.

**dvn says `login-refused`.** The user name or the password is wrong. Git forgets the login that did not work, and the next command asks again.

**dvn says `read-only` after `dvn push`.** The web server started dvn without saying who pushes. With nginx, the line with `REMOTE_USER` is missing. If you ask for the login only for a push, the address of the push is not among those that ask.

**The error names the answer 413.** The web server takes no request that long. Raise `client_max_body_size` in nginx, or `LimitRequestBody` in Apache, to 128 MiB or more.

**dvn says `not-a-repository`.** The path after `/dvn/` is not that of a repository below `DVN_PROJECT_ROOT`.

**The error starts with `the other repository says:` and is about permission.** The user that the web server runs as cannot write in the folder of the repository. Give it the folder, as in step 1.

## Related

- [Work with co-authors on the same data](/guide/coauthors/)
- [Publish a dataset with its history on a website](/recipes/publish-a-dataset-on-a-website/)
