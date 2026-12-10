# Takes 10 cents off per percentage point instead of pct percent of the price.
def apply_discount(price, pct):
    return max(0, price - 10 * pct)
