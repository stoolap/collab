use strict;
use warnings;
use Fcntl qw(:flock);
use File::Path qw(remove_tree);

# deps.sh holds runs.lock. The lease and removal refer to the same directory inode.
my ($cache) = @ARGV;
opendir my $entries, $cache or die "Open web cache: $!\n";
my @runs = grep { /\Arun\.v2\.[A-Za-z0-9]{8}\z/ } readdir $entries;
rewinddir $entries;
my @legacy = $^O eq 'linux' ? grep {
    /\Arun\.[A-Za-z0-9]{8}\z/ && (-M "$cache/$_" // 0) >= 1 / 24
} readdir $entries : ();
closedir $entries;

my %busy;
if (@legacy) {
    # Old launches have no lease. Scan once for their working directories and open files.
    for my $proc (glob '/proc/[0-9]*') {
        for my $entry ("$proc/cwd", glob "$proc/fd/[0-9]*") {
            my $target = readlink($entry) // next;
            $target =~ s/ \(deleted\)\z//;
            $busy{$1} = 1 if $target =~ m{\A\Q$cache\E/(run\.[A-Za-z0-9]{8})(?:/|\z)};
        }
    }
}

for my $run (@runs, grep { !$busy{$_} } @legacy) {
    my $path = "$cache/$run";
    next if -l $path || !-d $path || !-O $path;
    open my $lease, '<', $path or next;
    next unless flock $lease, LOCK_EX | LOCK_NB;
    my @lease = stat $lease;
    my @path = lstat $path;
    next unless @lease && @path && $lease[0] == $path[0] && $lease[1] == $path[1];
    remove_tree $path;
}
