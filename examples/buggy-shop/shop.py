"""A tiny shop calculator. It has deliberate bugs for nytem to find."""
import pyfiglet  # not installed: nytem should install it


def total(prices):
    t = 0
    for i in range(1, len(prices)):   # bug: skips the first price
        t += prices[i]
    return t


def discount(price, percent):
    return price - price * percent    # bug: percent is 10, not 0.10


def average(prices):
    return total(prices) / len(prices)  # crashes on an empty list


def greet(name):
    return "Hello, " + name.title()
